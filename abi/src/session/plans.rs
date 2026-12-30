use super::*;
use host::encoder::TuningValue;
use std::collections::BTreeMap;
type Tuning = BTreeMap<String, TuningValue>;
use host::session::{
    ColorMatrix,
    processing::{AudioPlan, GamepadPlan, InputPlan, LaunchPlan},
    screens::{MAX_SCREENS, ScreenUsage, Slot, select_slot},
};
use host::stream::{GamepadEffect, GamepadFeedback, InputEvent};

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
            if let InputEvent::GamepadState {
                pad, active_mask, ..
            } = &event
                && plan.applies_to(*pad)
                && *active_mask & (1 << *pad) != 0
            {
                event.adjust_stick_pair(plan.deadzones(), false, false);
                if let InputEvent::GamepadState {
                    left_x,
                    left_y,
                    right_x,
                    right_y,
                    left_trigger,
                    right_trigger,
                    ..
                } = &mut event
                {
                    let [left, right] = plan.sticks();
                    *left_x = scale_axis(*left_x, left);
                    *left_y = scale_axis(*left_y, left);
                    *right_x = scale_axis(*right_x, right);
                    *right_y = scale_axis(*right_y, right);
                    let [left, right] = plan.triggers();
                    *left_trigger = scale_trigger(*left_trigger, left);
                    *right_trigger = scale_trigger(*right_trigger, right);
                }
            }
            json(event)
        }
        "gamepad.feedback" => {
            let (plan, mut event): (GamepadPlan, GamepadFeedback) = parse(input)?;
            if plan.applies_to(event.pad) {
                if plan.swaps_feedback_channels() {
                    match &mut event.effect {
                        GamepadEffect::Rumble { low, high } => {
                            std::mem::swap(low, high);
                        }
                        GamepadEffect::HapticsPcm(pcm) => {
                            for frame in pcm.as_chunks_mut::<4>().0 {
                                frame.swap(0, 2);
                                frame.swap(1, 3);
                            }
                        }
                        _ => {}
                    }
                }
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

fn scale_axis(value: i16, percent: u8) -> i16 {
    (i32::from(value) * i32::from(percent) / 100) as i16
}

fn scale_trigger(value: u8, percent: u8) -> u8 {
    (u16::from(value) * u16::from(percent) / 100) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn shared_gamepad_vectors_match_the_session_dispatcher() {
        let mut cases = 0;
        for line in include_str!("../../tests/vectors.tsv").lines() {
            let parts: Vec<_> = line.split('\t').collect();
            if parts[0] != "session" || !matches!(parts[2], "gamepad.input" | "gamepad.feedback") {
                continue;
            }
            let result = call(parts[2], parts[3].as_bytes()).unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&result).unwrap(),
                serde_json::from_str::<Value>(parts[4]).unwrap(),
                "{line}"
            );
            cases += 1;
        }
        assert!(cases >= 4);
    }

    #[test]
    fn independent_channel_limits_reach_json_gamepad_transforms() {
        let plan = json!({"slots":1, "stick_deadzone":0, "right_deadzone":17000,
            "rumble_percent":100, "high_percent":25, "haptics_percent":100,
            "right_haptics_percent":10, "left_stick_percent":50,
            "right_stick_percent":75, "right_trigger_percent":50,
            "swap_feedback_channels":true});
        let transform = |method, event: Value| -> Value {
            let body = serde_json::to_vec(&json!([plan, event])).unwrap();
            serde_json::from_slice(&call(method, &body).unwrap()).unwrap()
        };
        let state = json!({"GamepadState":{"pad":0,"active_mask":1,"buttons":17,
            "left_trigger":9,"right_trigger":7, "left_x":900,"left_y":-1000,
            "right_x":15000,"right_y":-23000}});
        let mut adjusted = state.clone();
        adjusted["GamepadState"]["left_x"] = json!(450);
        adjusted["GamepadState"]["left_y"] = json!(-500);
        adjusted["GamepadState"]["right_x"] = json!(0);
        adjusted["GamepadState"]["right_y"] = json!(-17250);
        adjusted["GamepadState"]["right_trigger"] = json!(3);
        assert_eq!(transform("gamepad.input", state), adjusted);
        for pad in [0, 1] {
            let effect = json!({"pad":pad,"effect":{"Rumble":{"low":1000,"high":2000}}});
            let mut expected = effect.clone();
            if pad == 0 {
                expected["effect"]["Rumble"]["low"] = json!(2000);
                expected["effect"]["Rumble"]["high"] = json!(250);
            }
            assert_eq!(transform("gamepad.feedback", effect), expected);
        }
    }
}
