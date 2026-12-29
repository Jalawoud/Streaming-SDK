use super::*;
use host::encoder::TuningValue;
use std::collections::BTreeMap;
type Tuning = BTreeMap<String, TuningValue>;
use host::session::{
    ColorMatrix,
    processing::{AudioPlan, GamepadPlan, InputPlan, LaunchPlan},
    screens::{MAX_SCREENS, ScreenUsage, Slot, select_slot},
};
use host::stream::{GamepadFeedback, InputEvent};

fn slot(name: &str) -> Result<Slot> {
    match name {
        "empty" => Ok(Slot::Empty),
        "starting" => Ok(Slot::Starting),
        "streaming" => Ok(Slot::Streaming),
        "retained" => Ok(Slot::Retained),
        "stopping" => Ok(Slot::Stopping),
        _ => Err(Error::invalid("unknown display state")),
    }
}
pub(super) fn call(method: &str, input: &[u8]) -> Result<Vec<u8>> {
    match method {
        "matrix.rows" => {
            let matrix = ColorMatrix::new(parse(input)?)
                .ok_or_else(|| Error::invalid("invalid color matrix"))?;
            json(matrix.rows())
        }
        "matrix.write" => {
            let (m, mut tuning): (ColorMatrix, Tuning) = parse(input)?;
            m.write_tuning(&mut tuning);
            json(tuning)
        }
        "matrix.clear" => {
            let mut tuning: Tuning = parse(input)?;
            ColorMatrix::clear_tuning(&mut tuning);
            json(tuning)
        }
        "matrix.read" => json(ColorMatrix::from_tuning(&parse(input)?)),
        "gamepad.plan" => {
            let (slots, deadzone, rumble, haptics) = parse(input)?;
            let p = GamepadPlan::new(slots, deadzone, rumble, haptics)
                .ok_or_else(|| Error::invalid("invalid gamepad plan"))?;
            json(serde_json::json!({
                "slots":p.slots(),"stick_deadzone":p.stick_deadzone(),
                "rumble_percent":p.rumble_percent(),"haptics_percent":p.haptics_percent()
            }))
        }
        "launch.new" | "launch.for_stream" => {
            let plan = if method == "launch.new" {
                let (app, generation, visible, vsync) = parse(input)?;
                LaunchPlan::new(app, generation, visible, vsync)
            } else {
                let (info, visible, vsync) = parse(input)?;
                LaunchPlan::for_stream(&info, visible, vsync)
            };
            json(plan.map(|p|serde_json::json!({
                "app_id":p.app_id(),"generation":p.generation(),
                "keep_visible":p.keep_visible(),"disable_renderer_vsync":p.disable_renderer_vsync()
            })))
        }
        "merge" => {
            let mut plan = StreamPlan::default();
            let mut rejected = Vec::new();
            for (i, p) in parse::<Vec<StreamPlan>>(input)?.into_iter().enumerate() {
                plan.merge(p, |reason| rejected.push((i, reason)));
            }
            json(serde_json::json!({"plan":plan,"rejected":rejected}))
        }
        "rgb" => {
            let (matrix, rgb, max): (ColorMatrix, [u16; 3], u16) = parse(input)?;
            if !matches!(max, 255 | 1023 | 65535) || rgb.iter().any(|v| *v > max) {
                return Err(Error::invalid("invalid RGB code range"));
            }
            json(matrix.apply_rgb(rgb, max))
        }
        "compose" => {
            let (matrix, conversion): (ColorMatrix, [[f32; 4]; 3]) = parse(input)?;
            let result = matrix.compose(conversion);
            if !result.iter().flatten().all(|v| v.is_finite()) {
                return Err(Error::invalid("matrix overflow"));
            }
            json(result)
        }
        "audio_plan" => json(parse::<AudioPlan>(input)?.percentages()),
        "input_plan" => json(parse::<InputPlan>(input)?.pointer_percent()),
        "launch_plan" => {
            let (plan, stream): (LaunchPlan, StreamInfo) = parse(input)?;
            json(plan.matches(&stream))
        }
        "gamepad.input" => {
            let (plan, mut event): (GamepadPlan, InputEvent) = parse(input)?;
            if event
                .controller_slot()
                .is_some_and(|pad| plan.applies_to(pad))
            {
                event.adjust_stick_pair(plan.deadzones(), false, false)
            }
            json(event)
        }
        "gamepad.feedback" => {
            let (plan, mut event): (GamepadPlan, GamepadFeedback) = parse(input)?;
            if plan.applies_to(event.pad) {
                event
                    .effect
                    .attenuate_channels(plan.motors(), plan.haptics())
            }
            json(event)
        }
        "screens" => {
            let (create, groups): (bool, Vec<Vec<&str>>) = parse(input)?;
            let mut slots = [Slot::Empty; MAX_SCREENS as usize];
            if groups.len() > slots.len() {
                return Err(Error::invalid("too many displays"));
            }
            let mut usage = ScreenUsage::default();
            for (s, group) in slots.iter_mut().zip(groups) {
                for state in group {
                    *s = s.shared(slot(state)?);
                }
                usage.observe(*s);
            }
            json(
                serde_json::json!({"selected":select_slot(&slots,create),"lifecycle":usage.lifecycle(),"starting":usage.starting,"streaming":usage.streaming,"retained":usage.retained,"stopping":usage.stopping}),
            )
        }
        _ => Err(Error::unsupported()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn independent_channel_limits_reach_json_gamepad_transforms() {
        let plan = json!({"slots":1, "stick_deadzone":0, "right_deadzone":17000,
            "rumble_percent":100, "high_percent":25, "haptics_percent":100, "right_haptics_percent":10});
        let transform = |method, event: Value| -> Value {
            let body = serde_json::to_vec(&json!([plan, event])).unwrap();
            serde_json::from_slice(&call(method, &body).unwrap()).unwrap()
        };
        let state = json!({"GamepadState":{"pad":0,"active_mask":1,"buttons":17,
            "left_trigger":9,"right_trigger":7, "left_x":900,"left_y":-1000,
            "right_x":15000,"right_y":-23000}});
        let mut adjusted = state.clone();
        adjusted["GamepadState"]["right_x"] = json!(0);
        assert_eq!(transform("gamepad.input", state), adjusted);
        for pad in [0, 1] {
            let effect = json!({"pad":pad,"effect":{"Rumble":{"low":1000,"high":2000}}});
            let mut expected = effect.clone();
            if pad == 0 {
                expected["effect"]["Rumble"]["high"] = json!(500);
            }
            assert_eq!(transform("gamepad.feedback", effect), expected);
        }
    }
}
