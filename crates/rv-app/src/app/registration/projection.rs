//! Read-only projection of StateChart definition edges, with no execution policy.
use serde_json::Value;
use std::collections::HashSet;

/// Entry snapshots describe the past; only the latest live entry is running.
pub(super) fn event_progress_label(events: &[Value], index: usize, active: bool) -> &'static str {
    let Some(event) = events.get(index) else {
        return "";
    };
    if let Some(next) = events.get(index + 1) {
        match next["status"].as_str() {
            Some("blocked") => "已中断",
            Some("abandoned") => "已放弃",
            _ if next["phase"] == event["phase"] => "历史记录",
            _ => "已结束",
        }
    } else if active {
        "运行中"
    } else {
        "待恢复"
    }
}

/// Keep each snake row on the same column tracks, including a partial last row.
pub(super) fn overview_slots<'a>(
    ids: &[&'a str],
    columns: usize,
    reverse: bool,
) -> Vec<Option<&'a str>> {
    let columns = columns.max(1);
    let mut slots = vec![None; columns];
    for (index, id) in ids.iter().take(columns).enumerate() {
        slots[if reverse { columns - 1 - index } else { index }] = Some(*id);
    }
    slots
}

pub(super) fn nodes(graph: &Value) -> impl Iterator<Item = &Value> {
    graph["nodes"].as_array().into_iter().flatten()
}
/// Current step ordinal within the active engine stage, independent of UI selection.
pub(super) fn stage_position(graph: &Value, current: Option<&Value>) -> Option<(usize, usize)> {
    let phase = current.and_then(|value| {
        if value["status"] == "blocked" {
            value["resume_state"]
                .as_str()
                .or(value["error"]["phase"].as_str())
        } else {
            value["phase"].as_str()
        }
    });
    let id = if current.is_none() {
        "preparation"
    } else {
        let phase = phase?;
        nodes(graph).find(|node| node["value"] == phase)?["id"].as_str()?
    };
    let group = root(graph, id)?;
    let steps = nodes(graph)
        .filter(|node| node["parent"] == group)
        .filter_map(|node| node["id"].as_str())
        .collect::<Vec<_>>();
    if steps.is_empty() {
        return Some((usize::from(current.is_some()), 1));
    }
    let position = phase
        .and_then(|phase| {
            steps
                .iter()
                .position(|step| contains_phase(graph, step, phase))
        })
        .map(|index| index + 1)
        .unwrap_or(0);
    Some((position, steps.len()))
}
/// Match a leaf or any enclosing step without assuming the graph is flat.
pub(super) fn contains_phase(graph: &Value, id: &str, phase: &str) -> bool {
    let mut node = nodes(graph).find(|node| node["value"] == phase);
    let mut visited = HashSet::new();
    while let Some(current) = node {
        let Some(current_id) = current["id"].as_str() else {
            break;
        };
        if !visited.insert(current_id) {
            break;
        }
        if current_id == id {
            return true;
        }
        node = current["parent"]
            .as_str()
            .and_then(|parent| nodes(graph).find(|node| node["id"] == parent));
    }
    false
}
pub(super) fn step_finished(graph: &Value, id: &str, events: &[Value]) -> bool {
    events
        .iter()
        .enumerate()
        .rev()
        .find(|(_, event)| {
            event["status"] == "running"
                && event["phase"]
                    .as_str()
                    .is_some_and(|phase| contains_phase(graph, id, phase))
        })
        .is_some_and(|(index, _)| event_progress_label(events, index, false) == "已结束")
}
pub(super) fn root<'a>(graph: &'a Value, id: &'a str) -> Option<&'a str> {
    let mut id = id;
    let mut visited = HashSet::new();
    while visited.insert(id) {
        let node = nodes(graph).find(|n| n["id"] == id)?;
        match node["parent"].as_str() {
            Some(parent) => id = parent,
            None => return Some(id),
        }
    }
    None
}
pub(super) fn overview_edges(graph: &Value) -> HashSet<(String, String)> {
    graph["edges"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|edge| {
            edge["targets"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(move |target| {
                    let (a, b) = (
                        root(graph, edge["source"].as_str()?)?,
                        root(graph, target.as_str()?)?,
                    );
                    (a != b).then(|| (a.to_owned(), b.to_owned()))
                })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn stage_position_tracks_actual_nested_and_blocked_steps() {
        let graph = json!({"nodes":[
            {"id":"preparation","value":"preparation"},
            {"id":"check","value":"check","parent":"preparation"},
            {"id":"reset","value":"reset","parent":"preparation"},
            {"id":"register","value":"register"},
            {"id":"launch","value":"launch","parent":"register"},
            {"id":"welcome","value":"welcome","parent":"launch"},
            {"id":"fill","value":"fill","parent":"register"},
            {"id":"done","value":"done"}
        ]});
        assert_eq!(stage_position(&graph, None), Some((0, 2)));
        assert_eq!(
            stage_position(&graph, Some(&json!({"phase":"check"}))),
            Some((1, 2))
        );
        assert_eq!(
            stage_position(&graph, Some(&json!({"phase":"reset"}))),
            Some((2, 2))
        );
        assert_eq!(
            stage_position(&graph, Some(&json!({"phase":"welcome"}))),
            Some((1, 2))
        );
        assert_eq!(
            stage_position(
                &graph,
                Some(&json!({"status":"blocked","phase":"blocked","resume_state":"fill"}))
            ),
            Some((2, 2))
        );
        assert_eq!(
            stage_position(
                &graph,
                Some(&json!({"status":"completed","phase":"done","resume_state":"fill"}))
            ),
            Some((1, 1))
        );
        assert_eq!(
            stage_position(&graph, Some(&json!({"phase":"unknown"}))),
            None
        );
    }
    #[test]
    fn steps_use_observed_progress_including_nested_children() {
        let graph = json!({"nodes":[
            {"id":"register","value":"register"},
            {"id":"launch","value":"launch","parent":"register"},
            {"id":"welcome","value":"welcome","parent":"launch"},
            {"id":"email","value":"email","parent":"register"}
        ]});
        let mut events = vec![json!({"status":"running","phase":"welcome"})];
        assert!(contains_phase(&graph, "launch", "welcome"));
        assert!(!step_finished(&graph, "launch", &events));
        events.push(json!({"status":"blocked","phase":"blocked"}));
        assert!(!step_finished(&graph, "launch", &events));
        events.push(json!({"status":"running","phase":"welcome"}));
        events.push(json!({"status":"running","phase":"email"}));
        assert!(step_finished(&graph, "launch", &events));
        assert!(!step_finished(&graph, "email", &events));
    }
    #[test]
    fn snake_tracks_stay_aligned_for_wide_narrow_and_partial_rows() {
        assert_eq!(
            overview_slots(&["1", "2", "3"], 3, false),
            vec![Some("1"), Some("2"), Some("3")]
        );
        assert_eq!(
            overview_slots(&["4", "5"], 3, true),
            vec![None, Some("5"), Some("4")]
        );
        assert_eq!(
            overview_slots(&["3", "4"], 2, true),
            vec![Some("4"), Some("3")]
        );
        assert_eq!(overview_slots(&["5"], 2, false), vec![Some("5"), None]);
        assert_eq!(overview_slots(&["1"], 1, false), vec![Some("1")]);
    }
    #[test]
    fn historical_entries_finish_while_only_the_live_entry_runs() {
        let events = vec![
            json!({"status":"running","phase":"fill"}),
            json!({"status":"running","phase":"verify"}),
        ];
        assert_eq!(event_progress_label(&events, 0, true), "已结束");
        assert_eq!(event_progress_label(&events, 1, true), "运行中");
        assert_eq!(event_progress_label(&events, 1, false), "待恢复");
        let interrupted = vec![
            events[0].clone(),
            json!({"status":"blocked","phase":"blocked"}),
        ];
        assert_eq!(event_progress_label(&interrupted, 0, false), "已中断");
        let duplicate = vec![events[0].clone(), events[0].clone()];
        assert_eq!(event_progress_label(&duplicate, 0, true), "历史记录");
    }
    #[test]
    fn nested_steps_collapse_only_to_actual_cross_stage_edges() {
        let graph = json!({"nodes":[
            {"id":"register","parent":null}, {"id":"form","parent":"register"},
            {"id":"fill_email","parent":"form"}, {"id":"verify","parent":null},
            {"id":"wait_mail","parent":"verify"}, {"id":"backup","parent":null}
        ],"edges":[
            {"source":"fill_email","targets":["wait_mail"]},
            {"source":"form","targets":["wait_mail"]},
            {"source":"fill_email","targets":["form"]},
            {"source":"verify","targets":[]}
        ]});
        let before = graph.clone();
        assert_eq!(
            overview_edges(&graph),
            HashSet::from([("register".into(), "verify".into())])
        );
        assert_eq!(root(&graph, "fill_email"), Some("register"));
        assert_eq!(graph, before);
    }
    #[test]
    fn missing_nodes_and_parent_cycles_do_not_create_links() {
        let graph = json!({"nodes":[{"id":"a","parent":"b"},{"id":"b","parent":"a"},{"id":"done","parent":null}],
            "edges":[{"source":"a","targets":["done"]},{"source":"unknown","targets":["done"]}]});
        assert_eq!(root(&graph, "a"), None);
        assert!(overview_edges(&graph).is_empty());
    }
    #[test]
    fn internal_events_and_self_transitions_are_not_outgoing_overview_arrows() {
        let graph = json!({"nodes":[{"id":"verify","parent":null}],
            "edges":[{"source":"verify","targets":[]},{"source":"verify","targets":["verify"]}]});
        assert!(overview_edges(&graph).is_empty());
    }
}
