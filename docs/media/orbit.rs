// Included only in the temporary visual-tests build by orbit.py.
// Use GPUI's normal hit testing and mouse listeners. Never send OS events.
{
    use gpui::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};
    use std::io::Write;

    let request = dir.join("orbit.json");
    if background_qa() && request.exists() {
        let points: Vec<[f32; 2]> =
            serde_json::from_slice(&std::fs::read(&request).unwrap()).unwrap();
        let board = c.global::<Desktop>().board.as_ref().unwrap().1.clone();
        let mut raw = std::fs::File::create(dir.join("frames.rgba")).unwrap();
        let mut trace = Vec::new();
        let left = MouseButton::Left;
        let last = points.len() - 1;
        for (i, &[x, y]) in points.iter().enumerate() {
            let position = point(px(x), px(y));
            let event = match i {
                0 => PlatformInput::MouseDown(MouseDownEvent {
                    position, button: left, click_count: 1, ..Default::default()
                }),
                n if n == last => PlatformInput::MouseUp(MouseUpEvent {
                    position, button: left, click_count: 1, ..Default::default()
                }),
                _ => PlatformInput::MouseMove(MouseMoveEvent {
                    position, pressed_button: Some(left), ..Default::default()
                }),
            };
            w.dispatch_event(event, c);
            w.refresh();
            w.draw(c).clear(c);
            let scene = &board.read(c).usage.skyline;
            assert_eq!(scene.dragging.is_some(), i != last);
            assert!(!scene.hits.borrow().is_empty());
            if i == last {
                assert!(scene.drag_moved);
            }
            let camera = &scene.camera;
            trace.push([x, y, camera.yaw, camera.pitch]);
            let frame = w.render_to_image().unwrap();
            assert_eq!(frame.dimensions(), (2880, 1800));
            raw.write_all(frame.as_raw()).unwrap();
        }
        drop(raw);
        std::fs::write(dir.join("angles.json"), serde_json::to_vec(&trace).unwrap()).unwrap();
        std::fs::write(dir.join("orbit.done"), b"").unwrap();
        return;
    }
}
