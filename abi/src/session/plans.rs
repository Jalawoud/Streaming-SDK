use super::*;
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
                event.adjust_sticks(plan.stick_deadzone(), false, false)
            }
            json(event)
        }
        "gamepad.feedback" => {
            let (plan, mut event): (GamepadPlan, GamepadFeedback) = parse(input)?;
            if plan.applies_to(event.pad) {
                event
                    .effect
                    .attenuate(plan.rumble_percent(), plan.haptics_percent())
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
