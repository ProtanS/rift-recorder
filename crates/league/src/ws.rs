//! LCU websocket frames (WAMP 1.0, R4 Q1a): opcode 5 = subscribe, 8 = event. recorder.py does not use the
//! websocket; this is the phase-2 transport's frame format (see R4 for the sources).

use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct WsEvent {
    pub event: String,
    pub uri: String,
    pub event_type: String,
    pub data: Value,
}

/// `[5,"<event>"]`, e.g. `OnJsonApiEvent_lol-gameflow_v1_session`.
pub fn subscribe(event: &str) -> String {
    serde_json::json!([5, event]).to_string()
}

/// Opcode 8 only: `[8,"<event>",{"data":...,"eventType":"Update","uri":"/lol-gameflow/v1/gameflow-phase"}]`.
/// Anything else (other opcodes, malformed text) is None.
pub fn parse_frame(text: &str) -> Option<WsEvent> {
    let v: Value = serde_json::from_str(text).ok()?;
    let arr = v.as_array()?;
    if arr.len() < 3 || arr[0].as_u64()? != 8 {
        return None;
    }
    let event = arr[1].as_str()?.to_string();
    let payload = &arr[2];
    Some(WsEvent {
        event,
        uri: payload.get("uri").and_then(Value::as_str).unwrap_or_default().to_string(),
        event_type: payload.get("eventType").and_then(Value::as_str).unwrap_or_default().to_string(),
        data: payload.get("data").cloned().unwrap_or(Value::Null),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscribe_frame() {
        assert_eq!(subscribe("OnJsonApiEvent_lol-gameflow_v1_session"), r#"[5,"OnJsonApiEvent_lol-gameflow_v1_session"]"#);
    }

    #[test]
    fn handmade_frames_fixture() {
        let text = include_str!("../../../fixtures/raw/lcu-ws-frames-handmade.txt");
        let events: Vec<WsEvent> = text.lines().filter_map(parse_frame).collect();
        assert_eq!(events.len(), 2, "one gameflow-phase event and one non-event frame (opcode 5) are expected");
        assert_eq!(events[0].event, "OnJsonApiEvent_lol-gameflow_v1_gameflow-phase");
        assert_eq!(events[0].uri, "/lol-gameflow/v1/gameflow-phase");
        assert_eq!(events[0].event_type, "Update");
        assert_eq!(events[0].data, Value::String("InProgress".into()));
        assert_eq!(events[1].event, "OnJsonApiEvent_lol-gameflow_v1_session");
        assert_eq!(events[1].data["phase"], "ChampSelect");
    }

    #[test]
    fn non_event_opcodes_are_none() {
        assert_eq!(parse_frame(r#"[5,"OnJsonApiEvent"]"#), None);
        assert_eq!(parse_frame(r#"[6,"OnJsonApiEvent"]"#), None);
        assert_eq!(parse_frame("not json"), None);
        assert_eq!(parse_frame(r#"{"op":8}"#), None);
    }
}
