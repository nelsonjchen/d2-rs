// SPDX-License-Identifier: MPL-2.0
//! Rigid translations of unchanged artwork, the scene side of
//! `d2animate.TranslationTracks`.

/// One shape's translation across a collapsed tween. Offsets are diagram
/// coordinates relative to the first sample's integer position. Duration is
/// nanoseconds, matching `d2scene.Track`.
#[derive(Clone, Debug, PartialEq)]
pub struct ShapeTranslation {
    pub duration_ns: i64,
    pub keyframes: Vec<TranslationKeyframe>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TranslationKeyframe {
    pub offset: f64,
    pub x: f64,
    pub y: f64,
    pub easing: TranslationEasing,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TranslationEasing {
    Linear,
    Cubic { x1: f64, y1: f64, x2: f64, y2: f64 },
}

#[cfg(test)]
mod tests {
    use crate::target::TargetDiagram;

    fn board(json: &str) -> TargetDiagram {
        TargetDiagram::decode_json(json.as_bytes())
            .expect("json")
            .expect("diagram")
    }

    fn shape(id: &str, x: i64) -> String {
        format!(
            r#"{{"id":"{id}","type":"rectangle","pos":{{"x":{x},"y":0}},"width":20,"height":20,"motionOffset":{{"x":0,"y":0}}}}"#
        )
    }

    fn linear() -> TargetDiagram {
        board(&format!(
            r#"{{"tweenDurationMS":100,"root":{{"id":"r","type":"rectangle","width":10,"height":10}},"shapes":[{}],"tweenFrames":[{{"root":{{"id":"r","type":"rectangle","width":10,"height":10}},"shapes":[{}]}},{{"root":{{"id":"r","type":"rectangle","width":10,"height":10}},"shapes":[{}]}}]}}"#,
            shape("a", 10),
            shape("a", 0),
            shape("a", 5)
        ))
    }

    #[test]
    fn linear_motion_keeps_the_endpoints() {
        let tracks = linear().translation_tracks().expect("track");
        let track = tracks.get("a").expect("shape");
        assert_eq!(track.duration_ns, 100_000_000);
        assert_eq!(track.keyframes.len(), 2);
        assert_eq!(
            (track.keyframes[0].x, track.keyframes[0].offset),
            (0.0, 0.0)
        );
        assert_eq!(
            (track.keyframes[1].x, track.keyframes[1].offset),
            (10.0, 1.0)
        );
        assert!(matches!(
            track.keyframes[0].easing,
            super::TranslationEasing::Linear
        ));
    }

    #[test]
    fn a_connection_or_annotation_keeps_the_samples() {
        let wired = board(&format!(
            r#"{{"tweenDurationMS":100,"root":{{"id":"r","type":"rectangle","width":10,"height":10}},"shapes":[{},{}],"connections":[{{"id":"c","src":"a","dst":"b"}}],"tweenFrames":[{{"root":{{"id":"r","type":"rectangle","width":10,"height":10}},"shapes":[{},{}],"connections":[{{"id":"c","src":"a","dst":"b"}}]}},{{"root":{{"id":"r","type":"rectangle","width":10,"height":10}},"shapes":[{},{}],"connections":[{{"id":"c","src":"a","dst":"b"}}]}}]}}"#,
            shape("a", 10),
            shape("b", 0).replace(",\"motionOffset\":{\"x\":0,\"y\":0}", ""),
            shape("a", 0),
            shape("b", 0).replace(",\"motionOffset\":{\"x\":0,\"y\":0}", ""),
            shape("a", 5),
            shape("b", 0).replace(",\"motionOffset\":{\"x\":0,\"y\":0}", "")
        ));
        assert!(wired.translation_tracks().is_none(), "moving endpoint");

        let noted = board(&format!(
            r#"{{"tweenDurationMS":100,"root":{{"id":"r","type":"rectangle","width":10,"height":10}},"shapes":[{}],"tweenFrames":[{{"root":{{"id":"r","type":"rectangle","width":10,"height":10}},"shapes":[{{"id":"a","type":"rectangle","pos":{{"x":0,"y":0}},"width":20,"height":20,"motionOffset":{{"x":0,"y":0}},"annotation":{{"label":"n"}}}}]}},{{"root":{{"id":"r","type":"rectangle","width":10,"height":10}},"shapes":[{}]}}]}}"#,
            shape("a", 10),
            shape("a", 5)
        ));
        assert!(noted.translation_tracks().is_none(), "annotation");
    }

    #[test]
    fn explicit_ends_and_a_stationary_pin_do_not_collapse() {
        // Re-decode with explicit ends; the uniform clock is the collapse case.
        let ended = board(
            &serde_json::to_string(&serde_json::json!({
                "tweenDurationMS": 100,
                "tweenFrameEndsMS": [50, 100],
                "root": {"id": "r", "type": "rectangle", "width": 10, "height": 10},
                "shapes": [{"id": "a", "type": "rectangle", "pos": {"x": 10, "y": 0}, "width": 20, "height": 20, "motionOffset": {"x": 0.0, "y": 0.0}}],
                "tweenFrames": [
                    {"root": {"id": "r", "type": "rectangle", "width": 10, "height": 10}, "shapes": [{"id": "a", "type": "rectangle", "pos": {"x": 0, "y": 0}, "width": 20, "height": 20, "motionOffset": {"x": 0.0, "y": 0.0}}]},
                    {"root": {"id": "r", "type": "rectangle", "width": 10, "height": 10}, "shapes": [{"id": "a", "type": "rectangle", "pos": {"x": 5, "y": 0}, "width": 20, "height": 20, "motionOffset": {"x": 0.0, "y": 0.0}}]}
                ]
            }))
            .unwrap(),
        );
        assert!(ended.translation_tracks().is_none(), "explicit ends");
        let still = board(
            r#"{"tweenDurationMS":100,"root":{"id":"r","type":"rectangle","width":10,"height":10},"shapes":[{"id":"a","type":"rectangle","pos":{"x":0,"y":0},"width":20,"height":20,"motionOffset":{"x":0,"y":0}}],"tweenFrames":[{"root":{"id":"r","type":"rectangle","width":10,"height":10},"shapes":[{"id":"a","type":"rectangle","pos":{"x":0,"y":0},"width":20,"height":20,"motionOffset":{"x":0,"y":0}}]},{"root":{"id":"r","type":"rectangle","width":10,"height":10},"shapes":[{"id":"a","type":"rectangle","pos":{"x":0,"y":0},"width":20,"height":20,"motionOffset":{"x":0,"y":0}}]}]}"#,
        );
        assert!(still.translation_tracks().is_none(), "stationary");
    }

    #[test]
    fn ease_in_out_replaces_the_sampled_curve() {
        let ease = |t: f64| {
            if t < 0.5 {
                4.0 * t * t * t
            } else {
                let u = 1.0 - t;
                1.0 - 4.0 * u * u * u
            }
        };
        let pose = |t: f64| {
            let x = 10.0 * ease(t);
            serde_json::json!({
                "root": {"id": "r", "type": "rectangle", "width": 10, "height": 10},
                "shapes": [{
                    "id": "a",
                    "type": "rectangle",
                    "pos": {"x": 0, "y": 0},
                    "width": 20,
                    "height": 20,
                    "motionOffset": {"x": x, "y": 0.0}
                }]
            })
        };
        let mut samples = Vec::new();
        // An even sample count places a pose at exactly t = 0.5, which the
        // cubic verification (cubicMotionMidpoint) requires.
        for i in 0..6 {
            samples.push(pose(i as f64 / 6.0));
        }
        let value = serde_json::json!({
            "tweenDurationMS": 100,
            "root": {"id": "r", "type": "rectangle", "width": 10, "height": 10},
            "shapes": [{
                "id": "a",
                "type": "rectangle",
                "pos": {"x": 0, "y": 0},
                "width": 20,
                "height": 20,
                "motionOffset": {"x": 10.0, "y": 0.0}
            }],
            "tweenFrames": samples
        });
        let board = board(&serde_json::to_string(&value).unwrap());
        let tracks = board.translation_tracks().expect("cubic track");
        let track = tracks.get("a").expect("shape");
        assert_eq!(track.keyframes.len(), 3);
        assert_eq!(track.keyframes[1].offset, 0.5);
        assert_eq!(track.keyframes[1].x, 5.0);
        assert!(matches!(
            track.keyframes[0].easing,
            super::TranslationEasing::Cubic {
                y1: 0.0,
                y2: 0.0,
                ..
            }
        ));
        assert!(matches!(
            track.keyframes[1].easing,
            super::TranslationEasing::Cubic {
                y1: 1.0,
                y2: 1.0,
                ..
            }
        ));
    }
}
