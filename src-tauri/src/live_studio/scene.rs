//! The edit itself: Overtok's scene link as a locked Link source on top of a LIVE Studio scene, or
//! the games' video link right under it, in the settings file LIVE Studio reads once when it starts (`TTStore/services.json`). Pure: it
//! takes the parsed file and changes it, so tests hold it to the shapes seen on real installs.
//!
//! The shape (LIVE Studio 1.42, 2026-12): `SourceService.state` holds `scenes` (`id`,
//! `orientation` "vertical" | "horizontal"), `currentScene`, `lastScenes`, and `sceneSource[id]`
//! with `order` (bottom layer first) and `data[sourceId]`. LIVE Studio gives a new source its SDK
//! id (`sourceId`) and its `layerMap` row itself when it loads the scene.

use super::fit::{turn_link, Area, Shape, Size};
use serde::Deserialize;
use serde_json::{json, Map, Value};

/// The Overtok scene's shape, as the dashboard names it.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Canvas {
    Portrait,
    Landscape,
}

impl Canvas {
    fn of(orientation: &str) -> Option<Canvas> {
        [Canvas::Portrait, Canvas::Landscape]
            .into_iter()
            .find(|canvas| canvas.orientation() == orientation)
    }

    fn orientation(self) -> &'static str {
        match self {
            Canvas::Portrait => "vertical",
            Canvas::Landscape => "horizontal",
        }
    }

    /// The page's size: the scene link draws at 1080 × 1920 (or its side).
    fn size(self) -> Size {
        match self {
            Canvas::Portrait => (1080.0, 1920.0),
            Canvas::Landscape => (1920.0, 1080.0),
        }
    }

    /// LIVE Studio's own canvas units when the scene has no source to read them from.
    fn preview(self) -> Size {
        match self {
            Canvas::Portrait => (765.0, 1360.0),
            Canvas::Landscape => (1360.0, 765.0),
        }
    }
}

/// What a setup puts in LIVE Studio: the scene link (the overlays, on top) or the game link (the
/// browser game's video, right under them). Each comes from its own button and leaves the other.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Link {
    #[default]
    Scene,
    Game,
}

impl Link {
    /// The kind of an Overtok link, if it's one a setup adds.
    pub fn of(url: &str) -> Option<Link> {
        if is_scene_link(url) {
            Some(Link::Scene)
        } else if is_game_link(url) {
            Some(Link::Game)
        } else {
            None
        }
    }

    /// The name the source carries in LIVE Studio's list.
    pub fn name(self) -> &'static str {
        match self {
            Link::Scene => "Overtok",
            Link::Game => "Overtok game",
        }
    }

    /// A Link source of this kind, added by a setup or by hand.
    fn matches(self, source: &Value) -> bool {
        source.get("type").and_then(Value::as_str) == Some("browser")
            && source
                .get("payload")
                .and_then(|p| p.get("url"))
                .and_then(Value::as_str)
                .is_some_and(|url| Link::of(url) == Some(self))
    }

    /// A source this kind's setup added: its name and its kind of link.
    fn added(self, source: &Value) -> bool {
        self.matches(source) && source.get("name").and_then(Value::as_str) == Some(self.name())
    }
}

fn state(doc: &Value) -> Option<&Map<String, Value>> {
    doc.get("SourceService")?.get("state")?.as_object()
}

/// Whether the file has the shape this edit knows: a newer LIVE Studio may change it, and then
/// nothing is written (the dashboard shows the steps by hand).
pub fn known_shape(doc: &Value) -> bool {
    let Some(state) = state(doc) else {
        return false;
    };
    let scenes_ok = state
        .get("scenes")
        .and_then(Value::as_array)
        .is_some_and(|scenes| {
            scenes.iter().all(|scene| {
                scene.get("id").and_then(Value::as_str).is_some()
                    && scene.get("orientation").and_then(Value::as_str).is_some()
            })
        });
    let sources_ok = state
        .get("sceneSource")
        .and_then(Value::as_object)
        .is_some_and(|all| {
            all.values().all(|scene| {
                scene.get("order").and_then(Value::as_array).is_some()
                    && scene.get("data").and_then(Value::as_object).is_some()
            })
        });
    scenes_ok && sources_ok && state.get("currentScene").and_then(Value::as_str).is_some()
}

/// Whether LIVE Studio fills a phone's screen with a portrait LIVE (its Screen adaptation, as TikTok
/// last told it): with nothing picked, TikTok shows a Gaming LIVE whole between two black bars.
pub fn fills_screen(doc: &Value) -> bool {
    doc.pointer("/StreamSetting/state/portraitCropRatio")
        .and_then(Value::as_u64)
        == Some(1)
}

/// Overtok pages under `/o/` that aren't a scene: the camera's and the games' private video links,
/// and the version check.
const NOT_SCENES: [&str; 3] = ["camera-link", "game-link", "version"];

/// What follows `/o/` in an Overtok link (any account, any of its hosts), without its query,
/// fragment or last slash.
fn overtok_page(url: &str) -> Option<&str> {
    [
        "https://app.overtok.live/o/",
        "https://app.dev.overtok.live/o/",
        "http://localhost:3000/o/",
    ]
    .iter()
    .find_map(|start| url.strip_prefix(start))
    .map(|rest| {
        rest.split(['?', '#'])
            .next()
            .unwrap_or("")
            .trim_end_matches('/')
    })
}

/// Whether a link is an Overtok scene link (`/o/<token>`, any account), not one overlay's
/// (`/o/<token>/<kind>`) nor the camera's or games' link.
fn is_scene_link(url: &str) -> bool {
    overtok_page(url).is_some_and(|token| {
        !token.is_empty() && !token.contains('/') && !NOT_SCENES.contains(&token)
    })
}

/// Whether a link is the games' video link (`/o/game-link#<secret>`).
fn is_game_link(url: &str) -> bool {
    overtok_page(url) == Some("game-link")
}

/// Every source of every scene, with the size a whole Overtok page has in that scene's shape.
pub fn pages(doc: &mut Value) -> Vec<(Size, &mut Value)> {
    let shapes: Vec<(String, Canvas)> = state(doc)
        .and_then(|state| state.get("scenes")?.as_array())
        .into_iter()
        .flatten()
        .filter_map(|scene| {
            let canvas = Canvas::of(scene.get("orientation")?.as_str()?)?;
            Some((scene.get("id")?.as_str()?.to_string(), canvas))
        })
        .collect();
    state_mut(doc)
        .and_then(|state| state.get_mut("sceneSource")?.as_object_mut())
        .into_iter()
        .flatten()
        .filter_map(|(id, scene)| {
            let (_, canvas) = shapes.iter().find(|(of, _)| of == id)?;
            Some((canvas.size(), scene.get_mut("data")?.as_object_mut()?))
        })
        .flat_map(|(page, data)| data.values_mut().map(move |source| (page, source)))
        .collect()
}

/// The scene to add to: the one on show when it has the Overtok scene's shape, else the last one
/// used of that shape, else the first.
fn pick_scene(state: &Map<String, Value>, canvas: Canvas) -> Option<String> {
    let scenes = state.get("scenes")?.as_array()?;
    let shaped = |id: &str| {
        scenes.iter().any(|scene| {
            scene.get("id").and_then(Value::as_str) == Some(id)
                && scene.get("orientation").and_then(Value::as_str) == Some(canvas.orientation())
        })
    };
    let has_sources = |id: &str| {
        state
            .get("sceneSource")
            .and_then(|all| all.get(id))
            .is_some()
    };
    let current = state.get("currentScene").and_then(Value::as_str);
    let last = state
        .get("lastScenes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|scene| scene.get("id").and_then(Value::as_str));
    let all = scenes
        .iter()
        .filter_map(|scene| scene.get("id").and_then(Value::as_str));
    current
        .into_iter()
        .chain(last)
        .chain(all)
        .find(|id| shaped(id) && has_sources(id))
        .map(str::to_string)
}

/// LIVE Studio's canvas for a scene, in its own units: what an existing source was laid out on.
fn preview_of(scene: &Value, canvas: Canvas) -> Size {
    scene
        .get("data")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|data| data.values())
        .find_map(|source| {
            let transform = source.get("transform")?;
            let cx = transform.get("preview_cx")?.as_f64()?;
            let cy = transform.get("preview_cy")?.as_f64()?;
            (cx > 0.0 && cy > 0.0).then_some((cx, cy))
        })
        .unwrap_or_else(|| canvas.preview())
}

/// Takes out the sources `remove` picks from the scenes `scene_ids` names (all when `None`), with
/// their rows in `layerMap`. Returns how many went.
fn remove_sources(
    state: &mut Map<String, Value>,
    scene_ids: Option<&str>,
    remove: &dyn Fn(&Value) -> bool,
) -> usize {
    let mut gone: Vec<String> = Vec::new();
    if let Some(all) = state.get_mut("sceneSource").and_then(Value::as_object_mut) {
        for (scene_id, scene) in all.iter_mut() {
            if scene_ids.is_some_and(|only| only != scene_id) {
                continue;
            }
            let mut here: Vec<String> = Vec::new();
            if let Some(data) = scene.get_mut("data").and_then(Value::as_object_mut) {
                here = data
                    .iter()
                    .filter(|(_, source)| remove(source))
                    .map(|(id, _)| id.clone())
                    .collect();
                for id in &here {
                    data.remove(id);
                }
            }
            if let Some(order) = scene.get_mut("order").and_then(Value::as_array_mut) {
                order.retain(|id| id.as_str().is_none_or(|id| !here.iter().any(|g| g == id)));
            }
            gone.extend(here);
        }
    }
    if gone.is_empty() {
        return 0;
    }
    if let Some(layers) = state.get_mut("layerMap").and_then(Value::as_object_mut) {
        for orientation in layers.values_mut().filter_map(Value::as_object_mut) {
            orientation.retain(|_, ids| {
                !ids.as_array().is_some_and(|ids| {
                    ids.iter()
                        .any(|id| id.as_str().is_some_and(|id| gone.iter().any(|g| g == id)))
                })
            });
        }
    }
    gone.len()
}

fn state_mut(doc: &mut Value) -> Option<&mut Map<String, Value>> {
    doc.get_mut("SourceService")?
        .get_mut("state")?
        .as_object_mut()
}

/// Whether a source this kind's setup added is in the file, so there's something to undo.
pub fn has_setup_source(doc: &Value, link: Link) -> bool {
    state(doc)
        .and_then(|state| state.get("sceneSource"))
        .and_then(Value::as_object)
        .is_some_and(|all| {
            all.values().any(|scene| {
                scene
                    .get("data")
                    .and_then(Value::as_object)
                    .is_some_and(|data| data.values().any(|source| link.added(source)))
            })
        })
}

/// Undo: takes out this kind's setup source from every scene and leaves the rest of the file as
/// LIVE Studio has it now. Errors: `shape`, `no_backup` (nothing of the setup's in the file).
pub fn remove_setup_source(doc: &mut Value, link: Link) -> Result<(), String> {
    if !known_shape(doc) {
        return Err("shape".into());
    }
    let state = state_mut(doc).ok_or("shape")?;
    if remove_sources(state, None, &|source| link.added(source)) == 0 {
        return Err("no_backup".into());
    }
    Ok(())
}

/// Adds an Overtok link as a locked Link source filling the canvas of the scene of that shape, in the
/// shape the monitor has `room` for (`fit.rs`): the
/// scene link on top, the game link right under the Overtok scene link (on top without one). An
/// earlier link of the same kind there goes first, so a second setup never stacks two; the other
/// kind, one overlay's own link and the camera's link stay. `id` is the new source's id (a UUID).
/// Errors: `link` (not a link a setup adds), `shape` (a file this edit doesn't know), `no_scene`
/// (no LIVE Studio scene of that shape).
pub fn add_source(
    doc: &mut Value,
    url: &str,
    canvas: Canvas,
    id: &str,
    room: Option<Size>,
) -> Result<(), String> {
    let link = Link::of(url).ok_or("link")?;
    if !known_shape(doc) {
        return Err("shape".into());
    }
    let state = state_mut(doc).ok_or("shape")?;
    let scene_id = pick_scene(state, canvas).ok_or("no_scene")?;
    remove_sources(state, Some(&scene_id), &|source| link.matches(source));
    let scene = state
        .get_mut("sceneSource")
        .and_then(|all| all.get_mut(&scene_id))
        .ok_or("no_scene")?;
    let preview = preview_of(scene, canvas);
    let shape = Shape::of(canvas.size(), room);
    let whole = Area {
        x: 0.0,
        y: 0.0,
        w: preview.0,
        h: preview.1,
    };
    let source = json!({
        "id": id,
        "name": link.name(),
        "type": "browser",
        "track": 0,
        "lock": true,
        "visualId": id,
        "visible": true,
        "clip": { "x": 0, "y": 0, "z": 0, "w": 0 },
        "alwaysTop": false,
        "advancedFilters": [],
        "transform": shape.place(whole, preview),
        "schemaVersion": 0,
        "effectiveClip": { "x": 0, "y": 0, "z": 0, "w": 0 },
        "deactiveWhenNotShow": false,
        "stateData": { "isPlaceholder": false, "state": true, "bizState": true, "bizStateErrType": "none" },
        "payload": {
            "url": turn_link(url, shape.turned),
            "enableCustomResolution": true,
            "cx": shape.cx,
            "cy": shape.cy,
            "enableAudio": true
        }
    });
    let data = scene
        .get_mut("data")
        .and_then(Value::as_object_mut)
        .ok_or("shape")?;
    data.insert(id.to_string(), source);
    // The game under the overlays: just below the lowest Overtok scene link, else on top.
    let under = match link {
        Link::Scene => None,
        Link::Game => scene
            .get("order")
            .and_then(Value::as_array)
            .and_then(|order| {
                order.iter().position(|layer| {
                    layer
                        .as_str()
                        .and_then(|layer| scene.get("data")?.get(layer))
                        .is_some_and(|source| Link::Scene.matches(source))
                })
            }),
    };
    let order = scene
        .get_mut("order")
        .and_then(Value::as_array_mut)
        .ok_or("shape")?;
    let layer = Value::String(id.to_string());
    match under {
        Some(at) => order.insert(at, layer),
        None => order.push(layer),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINK: &str = "https://app.overtok.live/o/token-1";

    /// A file as LIVE Studio 1.42 wrote it on a Mac: a portrait scene on show with a camera, and a
    /// landscape one.
    fn file() -> Value {
        json!({
            "PluginService": { "state": {} },
            "SourceService": {
                "version": 0,
                "state": {
                    "scenes": [
                        { "id": "v1", "name": "Full-screen camera", "orientation": "vertical" },
                        { "id": "h1", "name": "Full-screen camera", "orientation": "horizontal" }
                    ],
                    "currentScene": "v1",
                    "lastScenes": [{ "id": "v1", "orientation": "vertical" }, { "id": "h1", "orientation": "horizontal" }],
                    "sceneSource": {
                        "v1": { "order": ["cam-v"], "data": { "cam-v": {
                            "id": "cam-v", "type": "camera",
                            "transform": { "preview_cx": 765, "preview_cy": 1360 }
                        } }, "theme": "Default" },
                        "h1": { "order": ["cam-h"], "data": { "cam-h": {
                            "id": "cam-h", "type": "camera",
                            "transform": { "preview_cx": 1360, "preview_cy": 765 }
                        } }, "theme": "Default" }
                    },
                    "layerMap": { "horizontal": { "s1": ["cam-h"] }, "vertical": { "s2": ["cam-v"] }, "dual": {} }
                }
            }
        })
    }

    fn scene<'a>(doc: &'a Value, id: &str) -> &'a Value {
        &doc["SourceService"]["state"]["sceneSource"][id]
    }

    #[test]
    fn adds_a_locked_link_on_top_of_the_current_scene() {
        let mut doc = file();
        add_source(&mut doc, LINK, Canvas::Portrait, "new-1", None).unwrap();
        let v1 = scene(&doc, "v1");
        assert_eq!(v1["order"], json!(["cam-v", "new-1"]));
        let source = &v1["data"]["new-1"];
        assert_eq!(source["type"], "browser");
        assert_eq!(source["name"], "Overtok");
        assert_eq!(source["lock"], true);
        assert_eq!(source["visualId"], "new-1");
        assert_eq!(
            source["payload"],
            json!({ "url": LINK, "enableCustomResolution": true, "cx": 1080.0, "cy": 1920.0, "enableAudio": true })
        );
        assert_eq!(scene(&doc, "h1")["order"], json!(["cam-h"]));
        // The rest of the file is untouched.
        assert_eq!(doc["PluginService"], json!({ "state": {} }));
    }

    #[test]
    fn tells_whether_fill_screen_is_picked() {
        let with =
            |ratio: Value| json!({ "StreamSetting": { "state": { "portraitCropRatio": ratio } } });
        assert!(fills_screen(&with(json!(1))));
        // Nothing picked, Fit to screen, and a LIVE Studio that doesn't say.
        assert!(!fills_screen(&with(json!(0))));
        assert!(!fills_screen(&with(json!(2))));
        assert!(!fills_screen(&file()));
    }

    #[test]
    fn scales_to_the_scene_canvas() {
        let mut doc = file();
        add_source(&mut doc, LINK, Canvas::Portrait, "new-1", None).unwrap();
        let transform = &scene(&doc, "v1")["data"]["new-1"]["transform"];
        let scale = transform["scaleX"].as_f64().unwrap();
        assert!((scale - 1360.0 / 1920.0).abs() < 1e-9);
        assert!(transform["translateX"].as_f64().unwrap().abs() < 1e-6);
        assert_eq!(transform["preview_cx"], json!(765.0));
        assert_eq!(transform["size"], json!({ "cx": 1080.0, "cy": 1920.0 }));
    }

    #[test]
    fn lays_the_page_down_where_the_monitor_would_cut_it() {
        let mut doc = file();
        let monitor = Some((1920.0, 1032.0));
        add_source(&mut doc, LINK, Canvas::Portrait, "new-1", monitor).unwrap();
        let source = &scene(&doc, "v1")["data"]["new-1"];
        assert_eq!(source["payload"]["url"], format!("{LINK}?turn=left"));
        assert_eq!(source["payload"]["cx"], 1834.0);
        assert_eq!(source["payload"]["cy"], 1032.0);
        // The numbers LIVE Studio drew upright over its whole canvas (Mac, 2026-12-22).
        let transform = &source["transform"];
        let near = |name: &str, want: f64| (transform[name].as_f64().unwrap() - want).abs() < 0.001;
        assert!(near("translateX", -297.2529) && near("translateY", 297.5));
        assert!(near("scaleX", 0.741_279) && near("rotateAngle", 90.0));
        // Set up again, or undone: it's still the setup's.
        assert!(has_setup_source(&doc, Link::Scene));
        add_source(&mut doc, LINK, Canvas::Portrait, "new-2", None).unwrap();
        assert_eq!(scene(&doc, "v1")["order"], json!(["cam-v", "new-2"]));
        let payload = &scene(&doc, "v1")["data"]["new-2"]["payload"];
        assert_eq!(payload["url"], LINK);
    }

    #[test]
    fn picks_the_scene_of_the_overtok_shape() {
        let mut doc = file();
        add_source(&mut doc, LINK, Canvas::Landscape, "new-1", None).unwrap();
        assert_eq!(scene(&doc, "h1")["order"], json!(["cam-h", "new-1"]));
        assert_eq!(scene(&doc, "v1")["order"], json!(["cam-v"]));
        let transform = &scene(&doc, "h1")["data"]["new-1"]["transform"];
        assert!((transform["scaleX"].as_f64().unwrap() - 765.0 / 1080.0).abs() < 1e-9);
    }

    #[test]
    fn answers_no_scene_without_one() {
        let mut doc = file();
        let state = &mut doc["SourceService"]["state"];
        state["scenes"] = json!([{ "id": "v1", "orientation": "vertical" }]);
        state["lastScenes"] = json!([]);
        let before = doc.clone();
        assert_eq!(
            add_source(&mut doc, LINK, Canvas::Landscape, "new-1", None),
            Err("no_scene".into())
        );
        assert_eq!(doc, before);
    }

    #[test]
    fn replaces_an_earlier_overtok_source() {
        let mut doc = file();
        add_source(
            &mut doc,
            "https://app.overtok.live/o/old",
            Canvas::Portrait,
            "old-1",
            None,
        )
        .unwrap();
        doc["SourceService"]["state"]["layerMap"]["vertical"]["s3"] = json!(["old-1"]);
        add_source(&mut doc, LINK, Canvas::Portrait, "new-1", None).unwrap();
        let v1 = scene(&doc, "v1");
        assert_eq!(v1["order"], json!(["cam-v", "new-1"]));
        assert!(v1["data"].get("old-1").is_none());
        let vertical = &doc["SourceService"]["state"]["layerMap"]["vertical"];
        assert!(vertical.get("s3").is_none());
        assert_eq!(vertical["s2"], json!(["cam-v"]));
    }

    #[test]
    fn keeps_other_link_sources() {
        let mut doc = file();
        let v1 = &mut doc["SourceService"]["state"]["sceneSource"]["v1"];
        v1["data"]["tf"] = json!({ "type": "browser", "payload": { "url": "https://tikfinity.zerody.one/widget/x" } });
        v1["order"] = json!(["cam-v", "tf"]);
        add_source(&mut doc, LINK, Canvas::Portrait, "new-1", None).unwrap();
        assert_eq!(scene(&doc, "v1")["order"], json!(["cam-v", "tf", "new-1"]));
    }

    #[test]
    fn keeps_a_single_overlay_link_placed_by_hand() {
        let mut doc = file();
        let v1 = &mut doc["SourceService"]["state"]["sceneSource"]["v1"];
        v1["data"]["chat"] = json!({ "type": "browser", "name": "Chat", "payload": { "url": "https://app.overtok.live/o/token-1/chat" } });
        v1["order"] = json!(["cam-v", "chat"]);
        add_source(&mut doc, LINK, Canvas::Portrait, "new-1", None).unwrap();
        assert_eq!(
            scene(&doc, "v1")["order"],
            json!(["cam-v", "chat", "new-1"])
        );
    }

    #[test]
    fn undo_takes_out_only_the_setups_source_and_keeps_later_changes() {
        let mut doc = file();
        add_source(&mut doc, LINK, Canvas::Portrait, "new-1", None).unwrap();
        assert!(has_setup_source(&doc, Link::Scene));
        doc["SourceService"]["state"]["layerMap"]["vertical"]["s9"] = json!(["new-1"]);
        // Changes made in LIVE Studio after the setup.
        let v1 = &mut doc["SourceService"]["state"]["sceneSource"]["v1"];
        v1["data"]["img"] = json!({ "type": "image", "name": "Logo" });
        v1["order"] = json!(["cam-v", "new-1", "img"]);
        doc["SourceService"]["state"]["scenes"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "id": "v2", "orientation": "vertical" }));

        remove_setup_source(&mut doc, Link::Scene).unwrap();
        assert_eq!(scene(&doc, "v1")["order"], json!(["cam-v", "img"]));
        assert!(scene(&doc, "v1")["data"].get("new-1").is_none());
        assert!(doc["SourceService"]["state"]["layerMap"]["vertical"]
            .get("s9")
            .is_none());
        assert_eq!(doc["SourceService"]["state"]["scenes"][2]["id"], "v2");
        assert!(!has_setup_source(&doc, Link::Scene));
        assert_eq!(
            remove_setup_source(&mut doc, Link::Scene),
            Err("no_backup".into())
        );
    }

    const GAME: &str = "https://app.overtok.live/o/game-link#secret-1";

    #[test]
    fn adds_the_game_link_under_the_overlays() {
        let mut doc = file();
        add_source(&mut doc, LINK, Canvas::Portrait, "scene-1", None).unwrap();
        add_source(&mut doc, GAME, Canvas::Portrait, "game-1", None).unwrap();
        let v1 = scene(&doc, "v1");
        assert_eq!(v1["order"], json!(["cam-v", "game-1", "scene-1"]));
        assert_eq!(v1["data"]["game-1"]["name"], "Overtok game");
        assert_eq!(v1["data"]["game-1"]["lock"], true);
        assert_eq!(v1["data"]["game-1"]["payload"]["url"], GAME);
        assert_eq!(v1["data"]["scene-1"]["name"], "Overtok");
    }

    #[test]
    fn adds_the_game_link_on_top_without_the_overlays() {
        let mut doc = file();
        add_source(&mut doc, GAME, Canvas::Portrait, "game-1", None).unwrap();
        assert_eq!(scene(&doc, "v1")["order"], json!(["cam-v", "game-1"]));
    }

    #[test]
    fn each_setup_replaces_only_its_own_link() {
        let mut doc = file();
        add_source(&mut doc, LINK, Canvas::Portrait, "scene-1", None).unwrap();
        add_source(&mut doc, GAME, Canvas::Portrait, "game-1", None).unwrap();
        add_source(&mut doc, GAME, Canvas::Portrait, "game-2", None).unwrap();
        assert_eq!(
            scene(&doc, "v1")["order"],
            json!(["cam-v", "game-2", "scene-1"])
        );
        // The overlays again: the game link stays, under them.
        add_source(&mut doc, LINK, Canvas::Portrait, "scene-2", None).unwrap();
        assert_eq!(
            scene(&doc, "v1")["order"],
            json!(["cam-v", "game-2", "scene-2"])
        );
    }

    #[test]
    fn replaces_a_game_link_pasted_by_hand() {
        let mut doc = file();
        let v1 = &mut doc["SourceService"]["state"]["sceneSource"]["v1"];
        v1["data"]["mine"] = json!({ "type": "browser", "name": "Game", "payload": { "url": "https://app.overtok.live/o/game-link#old" } });
        v1["order"] = json!(["cam-v", "mine"]);
        add_source(&mut doc, GAME, Canvas::Portrait, "game-1", None).unwrap();
        assert_eq!(scene(&doc, "v1")["order"], json!(["cam-v", "game-1"]));
        assert!(scene(&doc, "v1")["data"].get("mine").is_none());
    }

    #[test]
    fn undo_takes_out_one_kind_only() {
        let mut doc = file();
        add_source(&mut doc, LINK, Canvas::Portrait, "scene-1", None).unwrap();
        add_source(&mut doc, GAME, Canvas::Portrait, "game-1", None).unwrap();
        remove_setup_source(&mut doc, Link::Game).unwrap();
        assert_eq!(scene(&doc, "v1")["order"], json!(["cam-v", "scene-1"]));
        assert!(has_setup_source(&doc, Link::Scene));
        assert!(!has_setup_source(&doc, Link::Game));
        assert_eq!(
            remove_setup_source(&mut doc, Link::Game),
            Err("no_backup".into())
        );
    }

    #[test]
    fn refuses_a_link_no_setup_adds() {
        let mut doc = file();
        assert_eq!(
            add_source(
                &mut doc,
                "https://app.overtok.live/o/camera-link#x",
                Canvas::Portrait,
                "new-1",
                None,
            ),
            Err("link".into())
        );
    }

    #[test]
    fn tells_scene_links_from_overlay_links() {
        assert!(is_scene_link("https://app.overtok.live/o/abc"));
        assert!(is_scene_link("https://app.overtok.live/o/abc/"));
        assert!(is_scene_link("https://app.dev.overtok.live/o/abc?x=1"));
        assert!(!is_scene_link("https://app.overtok.live/o/abc/chat"));
        assert!(!is_scene_link("https://app.overtok.live/o/"));
        assert!(!is_scene_link("https://evil.example/o/abc"));
        assert!(!is_scene_link(
            "https://app.overtok.live/o/game-link#secret"
        ));
        assert!(!is_scene_link(
            "https://app.overtok.live/o/camera-link#secret"
        ));
        assert!(is_game_link("https://app.overtok.live/o/game-link#secret"));
        assert!(!is_game_link("https://app.overtok.live/o/game-link/x"));
        assert!(!is_game_link("https://evil.example/o/game-link#secret"));
    }

    #[test]
    fn falls_back_to_the_last_scene_of_the_shape() {
        let mut doc = file();
        doc["SourceService"]["state"]["currentScene"] = json!("h1");
        add_source(&mut doc, LINK, Canvas::Portrait, "new-1", None).unwrap();
        assert_eq!(scene(&doc, "v1")["order"], json!(["cam-v", "new-1"]));
    }

    #[test]
    fn refuses_an_unknown_shape() {
        let mut doc = json!({ "SourceService": { "state": { "scenes": {} } } });
        assert!(!known_shape(&doc));
        assert_eq!(
            add_source(&mut doc, LINK, Canvas::Portrait, "new-1", None),
            Err("shape".into())
        );
        assert!(known_shape(&file()));
    }
}
