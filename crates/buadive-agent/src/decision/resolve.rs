//! Finds the control a description means, such as "Reply on Dana's message", so a plan can
//! name steps on screens it has not seen yet. Rules answer the clear cases in microseconds;
//! anything else goes to the local model and then back to the planner.

use buadive_uia::{UiNode, UiSnapshot};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    Found(String),
    /// Nothing on screen matches yet.
    Missing,
    /// More than one control fits; these are their ids.
    Ambiguous(Vec<String>),
}

const ROLE_WORDS: &[(&str, &[&str])] = &[
    ("button", &["btn"]),
    ("btn", &["btn"]),
    ("icon", &["btn", "link", "img"]),
    ("link", &["link"]),
    ("checkbox", &["chk"]),
    ("toggle", &["chk", "btn"]),
    ("switch", &["chk", "btn"]),
    ("radio", &["rad"]),
    ("tab", &["tab"]),
    ("field", &["edit", "combo"]),
    ("box", &["edit", "combo", "chk"]),
    ("input", &["edit", "combo"]),
    ("textbox", &["edit", "combo"]),
    ("dropdown", &["combo", "btn"]),
    ("menu", &["menu", "btn"]),
    ("slider", &["slider"]),
];

const FILLER: &[&str] = &["the", "a", "an", "this", "that", "its", "s", "one", "labelled", "labeled", "called", "named"];

/// Words that start the part saying where the control is. "Sign in" stays whole because a
/// control with that exact name is matched first.
const BEFORE_CONTEXT: &[&str] = &["on", "for", "of", "in", "under", "beside", "near", "from", "by", "next"];

const ORDINALS: &[(&str, i32)] = &[
    ("first", 1), ("1st", 1), ("second", 2), ("2nd", 2), ("third", 3), ("3rd", 3), ("fourth", 4), ("4th", 4),
    ("fifth", 5), ("5th", 5), ("last", -1), ("bottom", -1), ("top", 1),
];

/// Lower-case words; "Dana's" is "dana".
fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace('’', "'")
        .replace("'s", "")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

fn usable(node: &UiNode) -> bool {
    node.is_interactive() && !matches!(node.role.as_str(), "doc" | "win" | "pane")
}

/// The words a control goes by: its name, or its tooltip or id when it has none.
fn label(node: &UiNode) -> Vec<String> {
    let text = [node.name.as_str(), node.help.as_deref().unwrap_or(""), node.automation_id.as_str()]
        .into_iter()
        .find(|t| !t.trim().is_empty())
        .unwrap_or("");
    words(text)
}

struct Query {
    head: Vec<String>,
    context: Vec<String>,
    roles: Vec<&'static str>,
    ordinal: Option<i32>,
}

fn parse(description: &str) -> Query {
    let mut all: Vec<String> = words(description).into_iter().filter(|w| !FILLER.contains(&w.as_str())).collect();
    let ordinal = all.iter().find_map(|w| ORDINALS.iter().find(|(o, _)| o == w).map(|&(_, n)| n));
    all.retain(|w| !ORDINALS.iter().any(|(o, _)| o == w));
    let split = all.iter().skip(1).position(|w| BEFORE_CONTEXT.contains(&w.as_str())).map(|i| i + 1);
    let (mut head, mut context) = match split {
        Some(at) if at + 1 < all.len() => (all[..at].to_vec(), all[at + 1..].to_vec()),
        _ => (all, Vec::new()),
    };
    let mut roles = Vec::new();
    head.retain(|w| match ROLE_WORDS.iter().find(|(name, _)| name == w) {
        // A role word alone is only a hint; "Menu" or "Switch account" may also be names.
        Some((_, kinds)) => {
            roles.extend_from_slice(kinds);
            false
        }
        None => true,
    });
    context.retain(|w| !["to", "row", "message", "email", "item", "entry", "section", "card", "line"].contains(&w.as_str()));
    Query { head, context, roles, ordinal }
}

/// 3 for the same words, 2 when one contains the other, 1 for at least half in common.
fn name_score(head: &[String], name: &[String]) -> u32 {
    if head.is_empty() || name.is_empty() {
        return 0;
    }
    let shared = name.iter().filter(|w| head.contains(w)).count();
    let covered = head.iter().filter(|w| name.contains(w)).count();
    if shared == name.len() && covered == head.len() {
        3
    } else if shared == name.len() || covered == head.len() {
        2
    } else if covered * 2 >= head.len() {
        1
    } else {
        0
    }
}

/// How many context words appear on the control's row, dialog or container.
fn context_score(snap: &UiSnapshot, node: &UiNode, context: &[String]) -> usize {
    if context.is_empty() {
        return 0;
    }
    let reach = node.rect.height().clamp(16, 48);
    let (_, y) = node.center();
    let mut near: Vec<String> = snap
        .nodes
        .iter()
        .filter(|n| (n.center().1 - y).abs() <= reach && !matches!(n.role.as_str(), "doc" | "win" | "pane"))
        .flat_map(|n| words(&n.name))
        .collect();
    for extra in [node.dialog_title.as_deref(), node.ancestor.as_deref()].into_iter().flatten() {
        near.extend(words(extra));
    }
    context.iter().filter(|w| near.contains(w)).count()
}

pub fn resolve(snap: &UiSnapshot, description: &str) -> Resolved {
    let wanted = words(description);
    if wanted.is_empty() {
        return Resolved::Missing;
    }
    let pick = |mut found: Vec<&UiNode>, ordinal: Option<i32>| {
        found.sort_by_key(|n| (n.center().1, n.center().0));
        match (found.len(), ordinal) {
            (0, _) => Resolved::Missing,
            (1, _) => Resolved::Found(found[0].id.clone()),
            (len, Some(n)) => {
                let index = if n < 0 { len as i32 + n } else { n - 1 };
                found.get(index as usize).map_or(Resolved::Missing, |node| Resolved::Found(node.id.clone()))
            }
            _ => Resolved::Ambiguous(found.iter().map(|n| n.id.clone()).collect()),
        }
    };
    let exact: Vec<&UiNode> = snap.nodes.iter().filter(|n| usable(n) && label(n) == wanted).collect();
    if !exact.is_empty() {
        return pick(exact, None);
    }
    let query = parse(description);
    if query.head.is_empty() && query.roles.is_empty() {
        return Resolved::Missing;
    }
    let fits = |n: &&UiNode| usable(n) && (query.roles.is_empty() || query.roles.contains(&n.role.as_str()));
    let scored: Vec<(u32, usize, &UiNode)> = snap
        .nodes
        .iter()
        .filter(fits)
        .filter_map(|n| {
            let named = if query.head.is_empty() { 1 } else { name_score(&query.head, &label(n)) };
            (named > 0).then(|| (named, context_score(snap, n, &query.context), n))
        })
        .collect();
    // Where it is matters more than how exactly it is named: "Reply" on the right row.
    let Some(best) = scored.iter().map(|&(named, context, _)| (context, named)).max() else {
        return Resolved::Missing;
    };
    let top: Vec<&UiNode> = scored.iter().filter(|s| (s.1, s.0) == best).map(|s| s.2).collect();
    // Several candidates and none where the description says: not on screen yet.
    if !query.context.is_empty() && best.0 == 0 && scored.len() > 1 {
        return Resolved::Missing;
    }
    pick(top, query.ordinal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use buadive_uia::{Rect, UiAction};

    fn node(id: &str, role: &str, name: &str, x: i32, y: i32) -> UiNode {
        UiNode {
            id: id.into(),
            role: role.into(),
            name: name.into(),
            rect: Rect { left: x - 40, top: y - 10, right: x + 40, bottom: y + 10 },
            actions: if role == "text" { Vec::new() } else { vec![UiAction::Invoke] },
            is_enabled: true,
            ..Default::default()
        }
    }

    fn mail() -> UiSnapshot {
        UiSnapshot {
            nodes: vec![
                node("e1", "btn", "Compose", 80, 60),
                node("e2", "btn", "Sign in", 900, 60),
                node("e3", "text", "Dana Reyes", 300, 200),
                node("e4", "btn", "Reply", 700, 200),
                node("e5", "btn", "Delete", 780, 200),
                node("e6", "text", "Omar Farouk", 300, 260),
                node("e7", "btn", "Reply", 700, 260),
                node("e8", "btn", "Delete", 780, 260),
                node("e9", "chk", "Newsletter", 300, 400),
                node("e10", "edit", "Search mail", 500, 60),
                node("e11", "btn", "Add to cart", 700, 500),
            ],
            ..Default::default()
        }
    }

    fn found(id: &str) -> Resolved {
        Resolved::Found(id.into())
    }

    #[test]
    fn finds_a_control_by_name_role_and_row() {
        let snap = mail();
        for (description, id) in [
            ("Compose", "e1"),
            ("the compose button", "e1"),
            ("Sign in", "e2"),
            ("Reply on Dana's message", "e4"),
            ("the delete button for Omar", "e8"),
            ("second reply button", "e7"),
            ("last delete", "e8"),
            ("the newsletter checkbox", "e9"),
            ("search field", "e10"),
            ("add to cart", "e11"),
        ] {
            assert_eq!(resolve(&snap, description), found(id), "{description}");
        }
    }

    #[test]
    fn says_when_it_is_not_there_or_not_clear() {
        let snap = mail();
        assert_eq!(resolve(&snap, "Reply"), Resolved::Ambiguous(vec!["e4".into(), "e7".into()]));
        assert_eq!(resolve(&snap, "reply on Priya's message"), Resolved::Missing);
        assert_eq!(resolve(&snap, "Publish"), Resolved::Missing);
        assert_eq!(resolve(&snap, ""), Resolved::Missing);
    }
}
