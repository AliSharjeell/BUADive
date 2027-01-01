use serde::Deserialize;
use serde_json::Value;

/// A question is deliberately distinct from action authorization.
/// Answers inform a new plan; they never grant consent or replay queued steps.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClarificationRequest {
    pub question: String,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub mode: ClarificationMode,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClarificationMode {
    #[default]
    Question,
    ManualTakeover,
}

impl ClarificationRequest {
    pub fn parse(args: &Value) -> Result<Self, String> {
        let mut req: Self = serde_json::from_value(args.clone())
            .map_err(|e| format!("Invalid ask_user arguments: {e}"))?;
        req.question = req.question.trim().to_owned();
        if req.question.is_empty() || req.question.chars().count() > 400 {
            return Err("Question must be 1-400 characters".into());
        }
        if req.options.len() > 4 {
            return Err("Provide at most four choices".into());
        }
        for option in &mut req.options {
            *option = option.trim().to_owned();
            if option.is_empty() || option.chars().count() > 120 {
                return Err("Each option must be 1-120 characters".into());
            }
        }
        for (i, option) in req.options.iter().enumerate() {
            if req.options[..i].iter().any(|previous| previous.eq_ignore_ascii_case(option)) {
                return Err("Choices must be distinct".into());
            }
        }
        if req.mode == ClarificationMode::ManualTakeover && !req.options.is_empty() {
            return Err("Manual takeover requires the person to act, not choose options".into());
        }
        Ok(req)
    }

    pub fn answer(&self, raw: &str) -> Option<String> {
        let value = raw.trim();
        (!value.is_empty() && value.chars().count() <= 4000).then(|| value.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn question_accepts_choices_or_free_text() {
        let req = ClarificationRequest::parse(&json!({"question":"Which vault?", "options":["Wax","Main"]})).unwrap();
        assert_eq!(req.options.len(), 2);
        assert_eq!(req.answer(" Wax "), Some("Wax".into()));
        assert_eq!(req.answer("A different vault"), Some("A different vault".into()));
        assert_eq!(req.answer(" "), None);
        assert!(ClarificationRequest::parse(&json!({"question":"What should I write?"})).is_ok());
    }

    #[test]
    fn invalid_or_duplicate_options_are_rejected() {
        for args in [
            json!({"question":" "}),
            json!({"question":"Which?", "options":["A","a"]}),
            json!({"question":"Which?", "options":["A","B","C","D","E"]}),
            json!({"question":"Which?", "options":[" "]}),
            json!({"question":"Which?", "approve":true}),
            json!({"question":"Which?", "mode":"manual_takeover", "options":["Continue"]}),
        ] {
            assert!(ClarificationRequest::parse(&args).is_err(), "{args}");
        }
    }

    #[test]
    fn manual_takeover_is_not_permission() {
        let req = ClarificationRequest::parse(&json!({"question":"Please complete the CAPTCHA yourself.", "mode":"manual_takeover"})).unwrap();
        assert_eq!(req.mode, ClarificationMode::ManualTakeover);
        assert!(req.options.is_empty());
    }
}
