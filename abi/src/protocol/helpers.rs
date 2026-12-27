use super::*;
use client::*;

pub(super) fn call(method: &str, input: &[u8]) -> Result<Vec<u8>> {
    match method {
        "source.valid_template" => json(Source::valid_template(&parse::<String>(input)?)),
        "source.parameters" => {
            let (source, actual): (Source, Source) = parse(input)?;
            json(source.parameters(&actual))
        }
        "source.overlaps" => {
            let (a, b): (Source, Source) = parse(input)?;
            json(a.overlaps(&b))
        }
        "source.path" => json(parse::<Source>(input)?.path()),
        "range.resolve" => {
            let (range, len): (ByteRange, u64) = parse(input)?;
            json(range.resolve(len))
        }
        "guard.applies" => {
            let (guard, event): (hooks::Guard, hooks::Event) = parse(input)?;
            json(guard.applies(&event))
        }
        "device.permits" => {
            let (policy, operation, values): (DevicePolicy, String, Values) = parse(input)?;
            json(policy.permits(&operation, &values))
        }
        "stages" => json(
            hooks::Stage::ALL
                .iter()
                .map(|stage| (stage, stage.hook().name(), stage.accepts_checks()))
                .collect::<Vec<_>>(),
        ),
        "display.scaled" => {
            let (display, percent): (DisplayMode, u32) = parse(input)?;
            json(display.scaled(percent))
        }
        "display.fps" => json(parse::<DisplayMode>(input)?.fps()),
        "gamepad.family" => json(parse::<GamepadMode>(input)?.family()),
        "agreement.matches" => {
            let (agreement, value): (Agreement, String) = parse(input)?;
            json(agreement.matches(&value))
        }
        "agreement.key" => json(parse::<Agreement>(input)?.key()),
        "control.lane" => json(parse::<ControlDelivery>(input)?.lane()),
        "adjustment.kind" => json(parse::<Adjustment>(input)?.kind()),
        "discovery.ordinary" => json(Discovery::ordinary(&parse(input)?)),
        "row" => json(Row::from(&parse::<Entry>(input)?)),
        "response.new" => {
            let (content, body): (Content, Vec<u8>) = parse(input)?;
            json(Response::new(content, body))
        }
        "response.text" => json(Response::text(parse::<String>(input)?)),
        "response.json" => json(Response::json(&parse(input)?)),
        "action.json" => json(parse::<ActionRequest>(input)?.json()),
        "session.button" => {
            let (bindings, action): (SessionBindings, SessionAction) = parse(input)?;
            json(bindings.button(action))
        }
        "session.by_id" => {
            let (bindings, id): (SessionBindings, u32) = parse(input)?;
            json(bindings.by_id(id))
        }
        "session.by_uuid" => {
            let (bindings, uuid): (SessionBindings, String) = parse(input)?;
            json(bindings.by_uuid(&uuid))
        }
        "session.reserved_title" => {
            let (bindings, title): (SessionBindings, String) = parse(input)?;
            json(bindings.reserved_title(&title))
        }
        "session.launchers" => json(
            parse::<SessionBindings>(input)?
                .launchers()
                .collect::<Vec<_>>(),
        ),
        "frame.encode_datagrams" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Datagram {
                sequence: u16,
                udp_bytes: u16,
                repair: bool,
                keyframe: bool,
                begin_ns: u64,
                end_ns: u64,
            }
            let (frame, packets): (FrameSent, Vec<Datagram>) = parse(input)?;
            let packets = packets
                .into_iter()
                .map(|p| SentDatagram {
                    sequence: p.sequence,
                    udp_bytes: p.udp_bytes,
                    repair: p.repair,
                    keyframe: p.keyframe,
                    begin_ns: p.begin_ns,
                    end_ns: p.end_ns,
                })
                .collect::<Vec<_>>();
            json(frame.encode_datagrams(&packets))
        }
        _ => Err(Error::unsupported()),
    }
}
