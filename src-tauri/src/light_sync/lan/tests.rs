use super::*;
use crate::light_sync::{Job, BEAT_COLORS};

#[test]
fn discovery_requires_the_chosen_device_model_and_local_sender() {
    let lights = [Light {
        sku: "H6008".into(),
        device: "AA:BB".into(),
    }];
    let mut reply =
        json!({"cmd":"scan","data":{"ip":"192.168.1.4","sku":"H6008","device":"aa:bb"}});
    let ip = Ipv4Addr::new(192, 168, 1, 4);
    assert_eq!(matching(&reply, ip, &lights), Some(0));
    assert_eq!(
        matching(&reply, Ipv4Addr::new(192, 168, 1, 3), &lights),
        None
    );
    reply["data"]["device"] = json!("aa:cc");
    assert_eq!(matching(&reply, ip, &lights), None);
    reply["data"]["device"] = json!("aa:bb");
    reply["data"]["sku"] = json!("H6009");
    assert_eq!(matching(&reply, ip, &lights), None);
}

#[test]
fn a_beat_wakes_the_lamp_and_stop_restores_its_white_and_power() {
    let fake = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    fake.set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let original = json!({"color":{"r":255,"g":240,"b":217},"onOff":0,"colorTemInKelvin":3100,"brightness":62});
    let mut room = Room {
        socket: UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap(),
        lamps: vec![Lamp {
            original: Some(serde_json::from_value(original).unwrap()),
            ..Lamp::new(
                fake.local_addr().unwrap(),
                Light {
                    sku: "H".into(),
                    device: "A".into(),
                },
            )
        }],
        next: 0,
        ping: Instant::now(),
    };
    let read = || receive(&fake).unwrap().1;
    assert_eq!(room.beat(&BEAT_COLORS).as_deref(), Some("#ff2d74"));
    assert_eq!(read(), json!({"cmd":"turn","data":{"value":1}}));
    assert_eq!(
        read(),
        json!({"cmd":"colorwc","data":{"color":{"r":255,"g":45,"b":116},"colorTemInKelvin":0}})
    );
    assert_eq!(room.beat(&BEAT_COLORS).as_deref(), Some("#ff7e20"));
    assert_eq!(read()["cmd"], "colorwc");
    drop(room);
    assert_eq!(
        read(),
        json!({"cmd":"colorwc","data":{"color":{"r":255,"g":240,"b":217},"colorTemInKelvin":3100}})
    );
    assert_eq!(read(), json!({"cmd":"turn","data":{"value":0}}));
}

fn test_room() -> (Room, UdpSocket, Light, Instant) {
    let fake = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    fake.set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let now = Instant::now();
    let light = Light {
        sku: "H6008".into(),
        device: "BB".into(),
    };
    let mut lamp = Lamp::new(fake.local_addr().unwrap(), light.clone());
    lamp.original = Some(
        serde_json::from_value(
            json!({"color":{"r":25,"g":40,"b":21},"onOff":1,"colorTemInKelvin":0,"brightness":62}),
        )
        .unwrap(),
    );
    let room = Room {
        socket: UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap(),
        lamps: vec![lamp],
        next: 0,
        ping: now,
    };
    (room, fake, light, now)
}

#[test]
fn local_sequence_takes_priority_over_beats_and_restores_once() {
    let (mut room, fake, light, now) = test_room();
    let read = || receive(&fake).unwrap().1;
    room.start(
        Job {
            step_ms: None,
            levels: None,
            lights: vec![light],
            frames: vec![
                Some(0xff0000),
                Some(0x0000ff),
                Some(0xff0000),
                Some(0x0000ff),
            ],
            strobe: false,
        },
        now,
    );
    room.tick(now, 3).unwrap();
    assert_eq!(read()["data"]["color"]["r"], 255);
    room.beat(&BEAT_COLORS).unwrap();
    room.tick(now + Duration::from_millis(199), 3).unwrap();
    room.tick(now + Duration::from_millis(200), 3).unwrap();
    assert_eq!(read()["data"]["color"]["b"], 255);
    for n in 2..=4 {
        room.tick(now + Duration::from_millis(n * 200), 3).unwrap();
    }
    assert_eq!(read()["data"]["color"]["r"], 255);
    assert_eq!(read()["data"]["color"]["b"], 255);
    assert_eq!(read()["data"]["color"]["g"], 40);
    assert!(!room.busy());
}

#[test]
fn flash_at_double_speed_dims_after_300_ms_and_restores_brightness_on_stop() {
    let (mut room, fake, light, now) = test_room();
    let read = || receive(&fake).unwrap().1;
    room.start(
        Job {
            step_ms: None,
            levels: None,
            lights: vec![light],
            frames: vec![Some(0xff0000), None, Some(0xff0000), None],
            strobe: true,
        },
        now,
    );
    room.tick(now, 2).unwrap();
    assert_eq!(read()["data"]["color"]["r"], 255);
    assert_eq!(read(), json!({"cmd":"brightness","data":{"value":100}}));
    let before = now + Duration::from_millis(299);
    room.tick(before, 2).unwrap();
    assert_eq!(room.wait(before), Duration::from_millis(1));
    room.tick(now + Duration::from_millis(300), 2).unwrap();
    assert_eq!(read(), json!({"cmd":"brightness","data":{"value":1}}));
    drop(room);
    assert_eq!(read()["data"]["color"]["g"], 40);
    assert_eq!(read(), json!({"cmd":"brightness","data":{"value":62}}));
}

#[test]
fn custom_flash_overrides_session_timing_and_levels() {
    let (mut room, fake, light, now) = test_room();
    let read = || receive(&fake).unwrap().1;
    let job: Job = serde_json::from_value(json!({
        "lights":[light],"frames":[16711680,null,16711680,null],"strobe":true,
        "stepMs":170,"levels":{"peak":60,"low":15}
    }))
    .unwrap();
    room.start(job, now);
    room.tick(now, 2).unwrap();
    assert_eq!(read()["cmd"], "colorwc");
    assert_eq!(read()["data"]["value"], 60);
    assert_eq!(room.wait(now), Duration::from_millis(170));
    room.tick(now + Duration::from_millis(170), 2).unwrap();
    assert_eq!(read()["data"]["value"], 15);
    drop(room);
    assert_eq!(read()["cmd"], "colorwc");
    assert_eq!(read()["data"]["value"], 62);
}

#[test]
fn beats_take_turns_through_the_streamers_colours_and_follow_a_shorter_list() {
    let (mut room, fake, _, _) = test_room();
    let colours = [0x00ff00, 0x0000ff, 0xffffff];
    assert_eq!(room.beat(&colours).as_deref(), Some("#00ff00"));
    assert_eq!(room.beat(&colours).as_deref(), Some("#0000ff"));
    // The list shrank mid-song: the next beat stays inside it.
    assert_eq!(room.beat(&[0xff0000]).as_deref(), Some("#ff0000"));
    assert_eq!(room.beat(&colours).as_deref(), Some("#00ff00"));
    let painted: Vec<Value> = std::iter::from_fn(|| receive(&fake).map(|(_, p)| p))
        .filter(|p| p["cmd"] == "colorwc")
        .map(|p| p["data"]["color"].clone())
        .collect();
    assert_eq!(painted.first(), Some(&json!({"r":0,"g":255,"b":0})));
}

#[test]
fn two_lamps_follow_their_own_colours_and_resume_after_a_reaction() {
    let (mut room, fake, light, now) = test_room();
    let (mut other, second, _, _) = test_room();
    let mut lamp = other.lamps.pop().unwrap();
    lamp.light.device = "CC".into();
    let lights = vec![light, lamp.light.clone()];
    room.lamps.push(lamp);
    let profiles = serde_json::from_value::<Vec<super::super::Profile>>(json!([
        {"mode":"fixed","colors":[255],"brightness":70,"rate":50},
        {"mode":"frequency","colors":[1,2,3],"brightness":80,"rate":10}
    ]))
    .unwrap();
    room.configure(&profiles).unwrap();
    assert_eq!(receive(&fake).unwrap().1["data"]["color"]["b"], 255);
    assert_eq!(receive(&fake).unwrap().1["data"]["value"], 70);
    room.react(&BEAT_COLORS, 1, 2).unwrap();
    assert_eq!(receive(&second).unwrap().1["data"]["color"]["b"], 3);
    room.start(
        Job {
            lights,
            frames: vec![Some(9), Some(10)],
            step_ms: None,
            levels: None,
            strobe: false,
        },
        now,
    );
    for ms in [0, 120, 240] {
        room.tick(now + Duration::from_millis(ms), 1).unwrap();
    }
    assert!(room.lamps[0].playing.is_none());
    assert!(room.lamps[1].playing.is_some());
    for b in [9, 10, 255] {
        assert_eq!(receive(&fake).unwrap().1["data"]["color"]["b"], b);
    }
    room.react(&BEAT_COLORS, 0, 1).unwrap();
    for ms in [600, 1200] {
        room.tick(now + Duration::from_millis(ms), 1).unwrap();
    }
    for b in [9, 10, 2] {
        assert_eq!(receive(&second).unwrap().1["data"]["color"]["b"], b);
    }
}
