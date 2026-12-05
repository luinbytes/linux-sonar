use std::{collections::{BTreeMap, HashMap}, process::Command, time::Duration};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::Channel;

const TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) fn command(program: &str, args: &[&str], timeout: Duration) -> Result<String> {
    // `timeout` supervises the process group while output() drains both pipes.
    let timeout = format!("{:.3}s", timeout.as_secs_f64().max(0.001));
    let output = Command::new("timeout")
        .args(["--kill-after=0.2s", &timeout, program])
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .with_context(|| format!("running {program} {}", args.join(" ")))?;
    match output.status.code() {
        Some(0) => Ok(String::from_utf8(output.stdout)
            .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())),
        Some(124) => bail!("{program} {} timed out", args.join(" ")),
        _ => bail!(
            "{program} {}: {}: {}",
            args.join(" "),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ),
    }
}

/// Current graph IDs for the five playback sinks and the processed mic (backend spec §1).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct NodeIds {
    pub channels: [Option<u32>; 5],
    pub mic: Option<u32>,
}

impl NodeIds {
    pub const fn get(&self, channel: Channel) -> Option<u32> {
        self.channels[channel.index()]
    }
}

/// One playback stream, identified by PipeWire node ID, not Pulse sink-input index (backend spec §2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stream {
    pub node_id: u32,
    pub app_name: String,
    pub channel: Option<Channel>,
    pub media_role: Option<String>,
}

/// Query and decode `pw-dump`; do not treat a failed command as an empty graph (backend spec §§1, 11).
pub fn dump() -> Result<Vec<Value>> {
    serde_json::from_str(&command("pw-dump", &[], TIMEOUT)?).context("decoding pw-dump")
}

/// Discover Sonar sinks and the processed mic, falling back to a physical HyperX source
/// when `Sonar_Mic` is absent (backend spec §§1, 11; UI spec §2).
pub fn node_ids() -> Result<NodeIds> {
    Ok(node_ids_from(&dump()?))
}

pub(crate) fn node_ids_from(graph: &[Value]) -> NodeIds {
    let mut ids = NodeIds::default();
    let mut hyperx = None;
    for obj in graph.iter().filter(|obj| obj["type"] == "PipeWire:Interface:Node") {
        let Some(id) = number(&obj["id"]) else { continue };
        let props = &obj["info"]["props"];
        let name = props["node.name"].as_str().unwrap_or_default();
        match props["media.class"].as_str() {
            Some("Audio/Sink") => {
                if let Some(channel) = Channel::ALL.into_iter().find(|ch| name == ch.sink_name()) {
                    let slot = &mut ids.channels[channel.index()];
                    *slot = (*slot).max(Some(id));
                }
            }
            Some("Audio/Source") if name == "Sonar_Mic" => {
                ids.mic = Some(ids.mic.map_or(id, |prev| prev.min(id)));
            }
            Some("Audio/Source")
                if props["node.description"].as_str().unwrap_or(name).starts_with("HyperX QuadCast") =>
            {
                hyperx = Some(hyperx.map_or(id, |prev: u32| prev.min(id)));
            }
            _ => {}
        }
    }
    ids.mic = ids.mic.or(hyperx);
    ids
}

fn number(value: &Value) -> Option<u32> {
    value.as_u64().and_then(|n| n.try_into().ok()).or_else(|| value.as_str()?.parse().ok())
}

/// Read `wpctl` volume (0.0–1.5) and mute state (backend spec §1).
pub fn volume(id: u32) -> Result<(f32, bool)> {
    let output = command("wpctl", &["get-volume", &id.to_string()], TIMEOUT)?;
    let value = output
        .split_once("Volume:")
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .and_then(|value| value.parse().ok())
        .unwrap_or(1.0);
    Ok((value, output.contains("[MUTED]")))
}

/// Set a `wpctl` volume clamped to 0.0–1.5 and formatted to four decimals (backend spec §1).
pub fn set_volume(id: u32, value: f32) -> Result<()> {
    let value = if value <= 0.0 { 0.0 } else { value.min(1.5) };
    command("wpctl", &["set-volume", &id.to_string(), &format!("{value:.4}")], TIMEOUT)?;
    Ok(())
}

/// Set `wpctl` mute state without adjusting volume (backend spec §1).
pub fn set_mute(id: u32, muted: bool) -> Result<()> {
    command("wpctl", &["set-mute", &id.to_string(), if muted { "1" } else { "0" }], TIMEOUT)?;
    Ok(())
}

/// Resolve app display names and Sonar links for real playback streams, sorted by ID.
/// Excludes Sonar, loopback, and EasyEffects nodes (backend spec §2).
pub fn active_streams(ids: &NodeIds) -> Result<Vec<Stream>> {
    Ok(streams_from(&dump()?, ids))
}

pub(crate) fn streams_from(graph: &[Value], ids: &NodeIds) -> Vec<Stream> {
    let clients: HashMap<_, _> = graph.iter()
        .filter(|obj| obj["type"] == "PipeWire:Interface:Client")
        .filter_map(|obj| Some((number(&obj["id"])?, obj["info"]["props"].as_object()?)))
        .collect();
    let mut streams = BTreeMap::new();
    for obj in graph.iter().filter(|obj| obj["type"] == "PipeWire:Interface:Node") {
        let props = &obj["info"]["props"];
        if props["media.class"] != "Stream/Output/Audio" {
            continue;
        }
        let name = props["node.name"].as_str().unwrap_or_default();
        if name.starts_with("Sonar_") || name.contains("easyeffects")
            || name.as_bytes().windows(8).any(|part| part.eq_ignore_ascii_case(b"loopback"))
        {
            continue;
        }
        let Some(node_id) = number(&obj["id"]) else { continue };
        // For anonymous nodes, consult their client only for missing/empty properties.
        let client = if !truthy(&props["application.name"])
            && !truthy(&props["application.process.binary"])
        {
            number(&props["client.id"]).and_then(|id| clients.get(&id))
        } else {
            None
        };
        let property = |key: &str| {
            let node = &props[key];
            if !truthy(node) {
                client.and_then(|props| props.get(key)).unwrap_or(node)
            } else {
                node
            }
        };
        streams.insert(node_id, Stream {
            node_id,
            app_name: crate::routing::resolve_app_name(property),
            channel: None,
            media_role: text(property("media.role")).map(str::to_owned),
        });
    }

    for obj in graph.iter().filter(|obj| obj["type"] == "PipeWire:Interface:Link") {
        let info = &obj["info"];
        let (Some(output), Some(input)) =
            (number(&info["output-node-id"]), number(&info["input-node-id"]))
        else { continue };
        if let Some(stream) = streams.get_mut(&output) {
            if let Some(channel) = Channel::ALL.into_iter().find(|&ch| ids.get(ch) == Some(input)) {
                stream.channel = Some(channel);
            }
        }
    }
    streams.into_values().collect()
}

pub(crate) fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.is_empty())
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64() != Some(0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    }
}

/// Translate a PipeWire node ID to a Pulse sink-input index and move it to the named
/// Sonar sink; failures carry the legacy command diagnostic (backend spec §§1, 8).
pub fn move_stream(node_id: u32, channel: Channel) -> Result<()> {
    move_with_map(node_id, channel, &sink_input_map()?)
}

pub(crate) fn sink_input_map() -> Result<HashMap<u32, u32>> {
    let output = command("pactl", &["list", "sink-inputs"], TIMEOUT)?;
    let mut indices = HashMap::new();
    let mut index = None;
    for line in output.lines() {
        if let Some(header) = line.trim().strip_prefix("Sink Input #") {
            index = header.parse().ok();
        } else if let Some(index) = index {
            if let Some((key, value)) = line.split_once('=') {
                if key.trim() == "object.id" {
                    if let Some(id) = value.trim().strip_prefix('"').and_then(|s| s.strip_suffix('"'))
                        .and_then(|s| s.parse().ok())
                    {
                        indices.insert(id, index);
                    }
                }
            }
        }
    }
    Ok(indices)
}

pub(crate) fn move_with_map(node_id: u32, channel: Channel, indices: &HashMap<u32, u32>) -> Result<()> {
    let index = indices.get(&node_id)
        .with_context(|| format!("[sonar-mixer] node {node_id} not in pactl sink-inputs"))?;
    let sink = channel.sink_name();
    command("pactl", &["move-sink-input", &index.to_string(), sink], TIMEOUT)
        .with_context(|| format!("[sonar-mixer] move {node_id}→{sink} failed"))?;
    Ok(())
}

pub(crate) fn sink_input_signature() -> Result<String> {
    command("pactl", &["list", "short", "sink-inputs"], TIMEOUT)
}

/// Read the current system default Pulse source name (backend spec §4).
pub fn default_source() -> Result<String> {
    Ok(command("pactl", &["get-default-source"], TIMEOUT)?.trim().to_owned())
}

/// Change the system default Pulse source (backend spec §4).
pub fn set_default_source(source: &str) -> Result<()> {
    command("pactl", &["set-default-source", source], TIMEOUT)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn anonymous_stream_uses_client_name_and_last_sonar_link() {
        let graph = [
            json!({"type":"PipeWire:Interface:Client","id":1,"info":{"props":{
                "application.name":"Spotify","media.role":"Music"
            }}}),
            json!({"type":"PipeWire:Interface:Node","id":2,"info":null}),
            json!({"type":"PipeWire:Interface:Node","id":3,"info":{"props":{
                "media.class":"Stream/Output/Audio","application.name":"","client.id":1
            }}}),
            json!({"type":"PipeWire:Interface:Node","id":4,"info":{"props":{
                "media.class":"Stream/Output/Audio","node.name":"sonar-LOOPBACK"
            }}}),
            json!({"type":"PipeWire:Interface:Link","info":{"output-node-id":3,"input-node-id":10}}),
            json!({"type":"PipeWire:Interface:Link","info":{"output-node-id":3,"input-node-id":11}}),
            json!({"type":"PipeWire:Interface:Link","info":{"output-node-id":3,"input-node-id":99}}),
        ];
        let ids = NodeIds { channels: [Some(10), Some(11), None, None, None], mic: None };
        assert_eq!(streams_from(&graph, &ids), [Stream {
            node_id: 3,
            app_name: "Spotify".into(),
            channel: Some(Channel::Chat),
            media_role: Some("Music".into()),
        }]);
    }
}
