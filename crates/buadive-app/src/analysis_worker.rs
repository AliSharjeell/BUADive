use buadive_core::{AppConfig, SteeringHub};
use std::{future::Future, time::Duration};
use tokio::{
    runtime::Handle,
    sync::oneshot::{self, error::TryRecvError},
    task::JoinHandle,
};

pub(crate) enum Command<'a> {
    Start(&'a str),
    Status,
    Stop,
    Invalid,
}

pub(crate) fn command(text: &str) -> Option<Command<'_>> {
    let text = text.trim();
    match text {
        "/think-status" => Some(Command::Status),
        "/think-stop" => Some(Command::Stop),
        text if buadive_core::app_command::is_analysis_command(text) => {
            let end = text.find(char::is_whitespace).unwrap_or(text.len());
            if &text[..end] == "/think" {
                Some(Command::Start(text[end..].trim()))
            } else {
                Some(Command::Invalid)
            }
        }
        _ => None,
    }
}

#[derive(Default)]
pub(crate) struct Analysis {
    job: Option<Job>,
    answer: Option<(u64, String)>,
    hidden: bool,
}

struct Job {
    epoch: u64,
    task: JoinHandle<()>,
    result: oneshot::Receiver<anyhow::Result<String>>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(crate) enum Status {
    Empty,
    Pending,
    Ready,
    Failed,
}

impl Analysis {
    pub(crate) fn config_changed(&mut self, old: &AppConfig, new: &AppConfig) {
        if old.provider != new.provider
            || old.model != new.model
            || old.account_id(&old.provider) != new.account_id(&new.provider)
            || old.api().openai_api_key != new.api().openai_api_key
            || old.api().openai_base_url != new.api().openai_base_url
        {
            *self = Self::default();
        }
    }

    pub(crate) fn has_job(&self, epoch: u64) -> bool {
        self.job.as_ref().is_some_and(|job| job.epoch == epoch)
    }

    pub(crate) fn start(
        &mut self,
        runtime: &Handle,
        hub: &SteeringHub,
        answer: impl Future<Output = anyhow::Result<String>> + Send + 'static,
    ) -> bool {
        let epoch = hub.cancel_epoch();
        if self.has_job(epoch) {
            return false;
        }
        let hub = hub.clone();
        let (send, result) = oneshot::channel();
        let task = runtime.spawn(async move {
            tokio::select! {
                biased;
                _ = hub.cancelled_since(epoch) => {}
                answer = tokio::time::timeout(Duration::from_secs(120), answer) => {
                    let _ = send.send(answer.map_err(anyhow::Error::from).and_then(|answer| answer));
                }
            }
        });
        *self = Self {
            job: Some(Job {
                epoch,
                task,
                result,
            }),
            answer: None,
            hidden: false,
        };
        true
    }

    pub(crate) fn check(&mut self, epoch: u64) -> Status {
        self.hidden = false;
        if !self.has_job(epoch) {
            self.job = None;
            return if self.answer(epoch).is_some() {
                Status::Ready
            } else {
                self.answer = None;
                Status::Empty
            };
        }
        let result = self.job.as_mut().unwrap().result.try_recv();
        match result {
            Ok(Ok(answer)) => {
                self.job = None;
                self.answer = Some((epoch, answer));
                Status::Ready
            }
            Err(TryRecvError::Empty) => Status::Pending,
            Ok(Err(_)) | Err(TryRecvError::Closed) => {
                self.job = None;
                Status::Failed
            }
        }
    }

    pub(crate) fn answer(&self, epoch: u64) -> Option<&str> {
        self.answer
            .as_ref()
            .filter(|(answer_epoch, _)| !self.hidden && *answer_epoch == epoch)
            .map(|(_, text)| text.as_str())
    }

    pub(crate) fn dismiss_answer(&mut self) {
        // A foreground follow-up hides the panel. /think-status can reopen it.
        self.hidden = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserves_only_explicit_commands_and_preserves_the_question() {
        assert!(matches!(
            command(" /think  A\nB "),
            Some(Command::Start("A\nB"))
        ));
        assert!(matches!(command("/think"), Some(Command::Start(""))));
        assert!(matches!(command("/think-status"), Some(Command::Status)));
        assert!(matches!(command("/think-stop"), Some(Command::Stop)));
        assert!(command("think carefully").is_none());
        for malformed in [
            "/Think open the document",
            "/think: open the document",
            "/thinking",
            "/think-status now",
            "/think-stop now",
        ] {
            assert!(
                matches!(command(malformed), Some(Command::Invalid)),
                "{malformed}"
            );
        }
    }

    #[tokio::test]
    async fn pending_worker_allows_other_work_and_reveals_only_on_request() {
        let hub = SteeringHub::new();
        let mut analysis = Analysis::default();
        let (finish, pending) = oneshot::channel();
        assert!(analysis.start(&Handle::current(), &hub, async move { Ok(pending.await?) }));
        assert!(!analysis.start(&Handle::current(), &hub, async {
            panic!("second worker started")
        }));
        let epoch = hub.cancel_epoch();
        assert!(matches!(analysis.check(epoch), Status::Pending));
        finish.send("result".to_string()).unwrap();
        let mut job = analysis.job.take().unwrap();
        (&mut job.task).await.unwrap();
        analysis.job = Some(job);
        assert_eq!(analysis.answer(epoch), None);
        assert!(matches!(analysis.check(epoch), Status::Ready));
        assert_eq!(analysis.answer(epoch), Some("result"));
        analysis.dismiss_answer();
        assert_eq!(analysis.answer(epoch), None);
        assert!(matches!(analysis.check(epoch), Status::Ready));
        assert_eq!(analysis.answer(epoch), Some("result"));
        analysis.dismiss_answer();
        hub.request_cancel();
        hub.reset_for_run();
        assert!(matches!(analysis.check(hub.cancel_epoch()), Status::Empty));
        assert_eq!(analysis.answer(hub.cancel_epoch()), None);
    }

    #[tokio::test]
    async fn changing_the_endpoint_discards_late_results_from_the_same_account() {
        let hub = SteeringHub::new();
        let mut analysis = Analysis::default();
        let mut cfg = AppConfig::default();
        cfg.provider = buadive_core::ProviderKind::OpenAiByok;
        let mut next = cfg.clone();
        let (mut finish, pending) = oneshot::channel::<String>();
        assert!(analysis.start(&Handle::current(), &hub, async move { Ok(pending.await?) }));
        analysis.config_changed(&cfg, &next);
        assert!(analysis.has_job(hub.cancel_epoch()));
        next.byok.openai_base_url = "https://other.example/v1".into();
        analysis.config_changed(&cfg, &next);
        tokio::time::timeout(Duration::from_secs(1), finish.closed())
            .await
            .unwrap();
        assert!(matches!(analysis.check(hub.cancel_epoch()), Status::Empty));
        assert!(!hub.is_cancelled());
    }

    #[tokio::test]
    async fn stop_drops_pending_work_even_after_foreground_resets_cancel_flag() {
        let hub = SteeringHub::new();
        let mut analysis = Analysis::default();
        let (finish, pending) = oneshot::channel::<String>();
        assert!(analysis.start(&Handle::current(), &hub, async move { Ok(pending.await?) }));
        hub.request_cancel();
        hub.reset_for_run();
        let mut job = analysis.job.take().unwrap();
        tokio::time::timeout(Duration::from_secs(1), &mut job.task)
            .await
            .unwrap()
            .unwrap();
        assert!(finish.is_closed());
        analysis.job = Some(job);
        assert!(matches!(analysis.check(hub.cancel_epoch()), Status::Empty));
    }

    #[tokio::test]
    async fn clearing_analysis_drops_the_worker_without_stopping_foreground() {
        let hub = SteeringHub::new();
        let mut analysis = Analysis::default();
        let (mut finish, pending) = oneshot::channel::<String>();
        assert!(analysis.start(&Handle::current(), &hub, async move { Ok(pending.await?) }));
        analysis = Analysis::default();
        tokio::time::timeout(Duration::from_secs(1), finish.closed())
            .await
            .unwrap();
        assert!(matches!(analysis.check(hub.cancel_epoch()), Status::Empty));
        assert!(!hub.is_cancelled());
    }
}
