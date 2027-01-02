//! The text the Dive-Vision driver reads and the grammar that holds its reply to it. The
//! adapter is trained on exactly these bytes (`training/dive_vision/driver_data.py`).

use std::path::PathBuf;

use crate::ril::{parse_reflex_ril, ReflexDecision, DIVE_DRIVER_SYSTEM};

/// One reply from the driver.
pub struct DriverReply {
    /// Its commands, in the order to carry them out.
    pub commands: Vec<ReflexDecision>,
    pub raw_ril: String,
    pub elapsed_ms: u64,
}

/// The commands of one reply, `«a;b;c»`: each is an ordinary RIL command.
pub fn driver_commands(raw: &str) -> Result<Vec<ReflexDecision>, String> {
    let body = raw.trim();
    let body = body.strip_prefix('«').unwrap_or(body);
    let body = body.strip_suffix('»').unwrap_or(body);
    let (mut commands, mut start, mut quoted, mut escaped) = (Vec::new(), 0, false, false);
    for (at, ch) in body.char_indices() {
        match ch {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ';' if !quoted => {
                commands.push(&body[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    commands.push(&body[start..]);
    commands.into_iter().map(|command| parse_reflex_ril(&format!("«{command}»"))).collect()
}

/// The driver adapter's name in the vision pack.
pub const DRIVER_ADAPTER_FILE: &str = "dive-vision-0.8b-v2.5-driver-lora-f16.gguf";

/// Most recent actions the model is shown, as many as its training data kept.
const HISTORY: usize = 6;

/// The driver adapter, when one is installed (`BUADIVE_DRIVER_LORA` overrides it).
pub fn driver_adapter() -> Option<PathBuf> {
    std::env::var_os("BUADIVE_DRIVER_LORA")
        .map(PathBuf::from)
        .or_else(|| Some(crate::onejev::vision_pack_dir()?.join(DRIVER_ADAPTER_FILE)))
        .filter(|path| path.is_file())
}

/// The user turn: the goal, the planner's steps, what is done and the screen.
pub fn driver_request(goal: &str, steps: &[String], done: &[String], screen: &str) -> String {
    let flat = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut goal = flat(goal);
    if let Some(first) = goal.chars().next() {
        goal.replace_range(..first.len_utf8(), &first.to_uppercase().to_string());
    }
    let plan: Vec<String> = steps.iter().enumerate().map(|(i, s)| format!("{}. {}", i + 1, flat(s))).collect();
    let done = match done {
        [] => "nothing yet".to_string(),
        done => done[done.len().saturating_sub(HISTORY)..].join("; "),
    };
    format!("GOAL: {goal}\nPLAN:\n{}\nDONE: {done}\nSCREEN:\n{screen}", plan.join("\n"))
}

pub fn driver_prompt(request: &str) -> String {
    format!(
        "<|im_start|>system\n{DIVE_DRIVER_SYSTEM}<|im_end|>\n<|im_start|>user\n{request}<|im_end|>\n\
         <|im_start|>assistant\n<think>\n\n</think>\n«"
    )
}

/// Up to eight actions for this screen joined by ";", or one reply that stands alone, naming
/// only controls that are on the screen and typing only into `fields`, so a field's label is
/// never typed into.
pub fn driver_grammar(ids: &[&str], fields: &[&str]) -> String {
    let mut actions = vec![r#"type-act"#, "key-act"];
    let mut eid = String::new();
    if !ids.is_empty() {
        actions.splice(0..0, ["click", "toggle", "select", "confirm"]);
        let choices = |ids: &[&str]| ids.iter().map(|id| format!("\"{id}\"")).collect::<Vec<_>>().join(" | ");
        let click = if fields.is_empty() { "eid" } else { "(eid | fid \">\" type-act)" };
        eid = format!(
            "click ::= \"click!\" {click}\ntoggle ::= \"toggle!\" eid\nselect ::= \"select!\" eid\n\
             confirm ::= \"confirm!click,\" eid\neid ::= {}\n",
            choices(ids)
        );
        if !fields.is_empty() {
            eid.push_str(&format!("fid ::= {}\n", choices(fields)));
        }
    }
    format!(
        "root ::= (action (\";\" action){{0,7}} | solo) \"»\"\naction ::= {}\n\
         solo ::= scroll | noop | done-act | escalate\n{eid}\
         type-act ::= \"type!\" qstr\n\
         key-act ::= \"key!\" [a-z0-9+_]{{1,32}}\n\
         scroll ::= \"scroll!\" (\"up\" | \"down\" | \"left\" | \"right\") \",\" [0-9]{{1,2}}\n\
         noop ::= \"noop!\"\n\
         done-act ::= \"done!\" qstr\n\
         escalate ::= \"escalate!plan,\" qstr\n\
         qstr ::= \"\\\"\" ( [^\"\\\\»\\n\\r] | \"\\\\\" [\"\\\\nt»] ){{0,240}} \"\\\"\"\n",
        actions.join(" | ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_request_is_written_as_the_training_data_wrote_it() {
        let request = driver_request(
            "search for flights\nto Dubai.",
            &["Type Dubai into To".into(), "Click Search flights".into()],
            &[],
            "WIN: \"Flights\" (chrome.exe)\ne5 edit \"To\"\n",
        );
        assert_eq!(
            request,
            "GOAL: Search for flights to Dubai.\nPLAN:\n1. Type Dubai into To\n2. Click Search flights\n\
             DONE: nothing yet\nSCREEN:\nWIN: \"Flights\" (chrome.exe)\ne5 edit \"To\"\n"
        );
        let done: Vec<String> = (1..=8).map(|i| format!("click \"b{i}\"")).collect();
        assert!(driver_request("x", &[], &done, "").contains("DONE: click \"b3\"; click \"b4\"; "));
        assert!(driver_prompt(&request).ends_with("<think>\n\n</think>\n«"));
    }

    #[test]
    fn the_grammar_names_only_controls_on_screen() {
        let grammar = driver_grammar(&["e3", "e12"], &["e12"]);
        assert!(grammar.contains("eid ::= \"e3\" | \"e12\"\nfid ::= \"e12\"\n"), "{grammar}");
        assert!(grammar.contains(r#"click ::= "click!" (eid | fid ">" type-act)"#), "{grammar}");
        assert!(grammar.contains(r#"qstr ::= "\"" ( [^"\\»\n\r] | "\\" ["\\nt»] ){0,240} "\"""#), "{grammar}");
        assert!(grammar.contains("action ::= click | toggle | select | confirm | type-act"));
        assert!(driver_grammar(&["e3"], &[]).contains("click ::= \"click!\" eid\n"));
        let empty = driver_grammar(&[], &[]);
        assert!(!empty.contains("eid") && !empty.contains("click"), "{empty}");
    }

    #[test]
    fn a_reply_holds_several_commands_in_order() {
        let commands = driver_commands(r#"«click!e3>type!"a; b \"c\"";toggle!e5;confirm!click,e9»"#).unwrap();
        assert_eq!(commands.len(), 3);
        let ReflexDecision::Actions { steps, .. } = &commands[0] else { panic!("{:?}", commands[0]) };
        assert_eq!(steps[1].step.args["text"], r#"a; b "c""#);
        assert!(matches!(commands[2], ReflexDecision::Confirm(_)));
        assert_eq!(driver_commands("«noop!»").unwrap(), [ReflexDecision::Noop]);
        assert!(driver_commands("«click!e3;»").is_err());
    }
}
