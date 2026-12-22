//! OBS as LIVE Studio's camera, set straight (2026-12-22). LIVE Studio starts every camera source
//! flipped, like a mirror. When the camera is OBS (its Virtual Camera), the flip, or a turn, takes
//! the whole OBS picture with it: overlays land on the wrong side and their text reads backwards.
//! So a setup turns the flip and the turn off on those sources, and on no other camera: a
//! streamer's own webcam may stay a mirror. What they were is kept in the app's data, for undo.

use super::scene::Link;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::Path;

/// The name OBS gives its camera, on Windows and on a Mac; LIVE Studio's own scene templates use
/// it too.
const OBS_CAMERA: &str = "obs virtual camera";

/// How an OBS camera was flipped and turned.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Turn {
    pub flip_h: bool,
    pub flip_v: bool,
    pub rotate_angle: f64,
}

/// One OBS camera a setup set straight, and how it was.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Straightened {
    scene: String,
    source: String,
    #[serde(flatten)]
    pub was: Turn,
}

fn is_obs(source: &Value) -> bool {
    source.get("type").and_then(Value::as_str) == Some("camera")
        && source
            .get("payload")
            .and_then(|payload| payload.get("name"))
            .and_then(Value::as_str)
            .is_some_and(|name| name.to_lowercase().contains(OBS_CAMERA))
}

/// How a source is flipped or turned; none when it's straight.
fn turn_of(source: &Value) -> Option<Turn> {
    let transform = source.get("transform")?;
    let on = |name: &str| transform.get(name).and_then(Value::as_bool) == Some(true);
    let turn = Turn {
        flip_h: on("flipH"),
        flip_v: on("flipV"),
        rotate_angle: transform
            .get("rotateAngle")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
    };
    (turn.flip_h || turn.flip_v || turn.rotate_angle % 360.0 != 0.0).then_some(turn)
}

fn set_turn(source: &mut Value, turn: Option<Turn>) {
    if let Some(transform) = source.get_mut("transform").and_then(Value::as_object_mut) {
        transform.insert("flipH".into(), json!(turn.is_some_and(|t| t.flip_h)));
        transform.insert("flipV".into(), json!(turn.is_some_and(|t| t.flip_v)));
        let angle = turn.map_or(json!(0), |t| json!(t.rotate_angle));
        transform.insert("rotateAngle".into(), angle);
    }
}

fn scenes(doc: &Value) -> Option<&Map<String, Value>> {
    doc.get("SourceService")?
        .get("state")?
        .get("sceneSource")?
        .as_object()
}

/// The OBS cameras in every scene.
fn obs_cameras(doc: &Value) -> impl Iterator<Item = (&String, &String, &Value)> {
    scenes(doc).into_iter().flatten().flat_map(|(scene, of)| {
        of.get("data")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter(|(_, source)| is_obs(source))
            .map(move |(id, source)| (scene, id, source))
    })
}

pub fn count(doc: &Value) -> usize {
    obs_cameras(doc).count()
}

/// The OBS cameras flipped or turned.
pub fn turned(doc: &Value) -> Vec<Straightened> {
    obs_cameras(doc)
        .filter_map(|(scene, id, source)| {
            Some(Straightened {
                scene: scene.clone(),
                source: id.clone(),
                was: turn_of(source)?,
            })
        })
        .collect()
}

fn source_mut<'a>(doc: &'a mut Value, at: &Straightened) -> Option<&'a mut Value> {
    doc.get_mut("SourceService")?
        .get_mut("state")?
        .get_mut("sceneSource")?
        .get_mut(&at.scene)?
        .get_mut("data")?
        .get_mut(&at.source)
}

/// Turns the flip and the turn off on every OBS camera; answers which, and how they were.
pub fn straighten(doc: &mut Value) -> Vec<Straightened> {
    let found = turned(doc);
    for camera in &found {
        if let Some(source) = source_mut(doc, camera) {
            set_turn(source, None);
        }
    }
    found
}

/// Undo: puts the cameras back as they were, but for one that's gone, isn't OBS any more, or that
/// the streamer flipped or turned again since. Answers how many.
pub fn turn_back(doc: &mut Value, cameras: &[Straightened]) -> usize {
    cameras
        .iter()
        .filter(|camera| {
            source_mut(doc, camera)
                .filter(|source| is_obs(source) && turn_of(source).is_none())
                .map(|source| set_turn(source, Some(camera.was)))
                .is_some()
        })
        .count()
}

/// What each setup set straight, until its undo.
#[derive(Default, Deserialize, Serialize)]
struct Kept(BTreeMap<String, Vec<Straightened>>);

fn read(file: &Path) -> Kept {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn write(file: &Path, kept: &Kept) -> std::io::Result<()> {
    std::fs::write(file, serde_json::to_string(kept)?)
}

/// The cameras this kind of setup set straight.
pub fn kept(file: &Path, link: Link) -> Vec<Straightened> {
    read(file).0.remove(link.name()).unwrap_or_default()
}

/// Adds the cameras a setup set straight to those of the setups before it: a second setup finds
/// them straight, and undo still has to know how they were.
pub fn keep(file: &Path, link: Link, cameras: &[Straightened]) -> std::io::Result<()> {
    if cameras.is_empty() {
        return Ok(());
    }
    let mut kept = read(file);
    let of = kept.0.entry(link.name().into()).or_default();
    of.retain(|old| {
        !cameras
            .iter()
            .any(|new| new.scene == old.scene && new.source == old.source)
    });
    of.extend_from_slice(cameras);
    write(file, &kept)
}

/// Forgets a setup's cameras once it's undone.
pub fn forget(file: &Path, link: Link) -> std::io::Result<()> {
    let mut kept = read(file);
    if kept.0.remove(link.name()).is_none() {
        return Ok(());
    }
    write(file, &kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn camera(name: &str, flip_h: bool, flip_v: bool, angle: f64) -> Value {
        json!({
            "type": "camera",
            "payload": { "name": name, "deviceId": "secret" },
            "transform": {
                "translateX": 4, "scaleX": 0.5,
                "flipH": flip_h, "flipV": flip_v, "rotateAngle": angle
            }
        })
    }

    fn file(scenes: Value) -> Value {
        json!({ "SourceService": { "state": { "sceneSource": scenes } } })
    }

    fn at<'a>(doc: &'a Value, scene: &str, id: &str) -> &'a Value {
        &doc["SourceService"]["state"]["sceneSource"][scene]["data"][id]
    }

    /// A webcam (a mirror, as LIVE Studio adds it) and OBS, in two scenes, and a Link named like OBS.
    fn mixed() -> Value {
        file(json!({
            "v1": { "data": {
                "webcam": camera("FaceTime HD Camera", true, false, 0.0),
                "obs": camera("OBS Virtual Camera", true, false, 180.0),
                "link": { "type": "browser", "payload": { "name": "OBS Virtual Camera" },
                    "transform": { "flipH": true, "flipV": false, "rotateAngle": 0 } }
            } },
            "h1": { "data": {
                "obs2": camera("obs virtual camera (2)", false, true, 0.0),
                "straight": camera("OBS Virtual Camera", false, false, 0.0)
            } }
        }))
    }

    #[test]
    fn sets_only_obs_cameras_straight_in_every_scene() {
        let mut doc = mixed();
        let before = doc.clone();
        assert_eq!(count(&doc), 3);
        let fixed = straighten(&mut doc);
        assert_eq!(fixed.len(), 2);
        for (scene, id) in [("v1", "obs"), ("h1", "obs2")] {
            let transform = &at(&doc, scene, id)["transform"];
            assert_eq!(transform["flipH"], json!(false));
            assert_eq!(transform["flipV"], json!(false));
            assert_eq!(transform["rotateAngle"], json!(0));
            // Its place and size stay.
            assert_eq!(transform["translateX"], json!(4));
            assert_eq!(transform["scaleX"], json!(0.5));
        }
        for (scene, id) in [("v1", "webcam"), ("v1", "link"), ("h1", "straight")] {
            assert_eq!(at(&doc, scene, id), at(&before, scene, id));
        }
        assert!(turned(&doc).is_empty());
        assert!(straighten(&mut doc).is_empty());
    }

    #[test]
    fn undo_puts_them_back_as_they_were() {
        let mut doc = mixed();
        let before = doc.clone();
        let fixed = straighten(&mut doc);
        assert_eq!(turn_back(&mut doc, &fixed), 2);
        assert_eq!(doc, before);
    }

    #[test]
    fn undo_leaves_what_the_streamer_changed_since() {
        let mut doc = mixed();
        let fixed = straighten(&mut doc);
        let data = &mut doc["SourceService"]["state"]["sceneSource"]["v1"]["data"];
        data["obs"]["transform"]["flipV"] = json!(true);
        doc["SourceService"]["state"]["sceneSource"]["h1"]["data"] =
            json!({ "obs2": camera("Logitech", false, false, 0.0) });
        let changed = doc.clone();
        assert_eq!(turn_back(&mut doc, &fixed), 0);
        assert_eq!(doc, changed);
    }

    #[test]
    fn a_file_of_another_shape_has_no_cameras() {
        for mut doc in [json!({}), json!({ "SourceService": 1 }), file(json!([]))] {
            assert_eq!(count(&doc), 0);
            assert!(straighten(&mut doc).is_empty());
        }
    }

    #[test]
    fn keeps_how_they_were_until_that_setups_undo() {
        let path =
            std::env::temp_dir().join(format!("overtok-cams-{}.json", super::super::new_id()));
        assert!(kept(&path, Link::Scene).is_empty());
        let mut doc = mixed();
        let fixed = straighten(&mut doc);
        keep(&path, Link::Scene, &fixed).unwrap();
        // Set up again, with nothing to fix: undo still knows.
        keep(&path, Link::Scene, &[]).unwrap();
        assert_eq!(kept(&path, Link::Scene), fixed);
        // Flipped by hand and set up again: the newest of that one, the other still there.
        let mut again = fixed[..1].to_vec();
        again[0].was.rotate_angle = 90.0;
        keep(&path, Link::Scene, &again).unwrap();
        let all = kept(&path, Link::Scene);
        assert_eq!(all.len(), 2);
        assert!(all.contains(&again[0]));
        assert!(kept(&path, Link::Game).is_empty());
        forget(&path, Link::Game).unwrap();
        assert_eq!(kept(&path, Link::Scene).len(), 2);
        forget(&path, Link::Scene).unwrap();
        assert!(kept(&path, Link::Scene).is_empty());
        std::fs::remove_file(path).unwrap();
    }
}
