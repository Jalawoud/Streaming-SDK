# Add features without taking over a provider

Use a cooperative point when several extensions can operate on one request. The operation owner keeps the device, dispatch, validation and final decision. A plugin can publish its own points without registering any new feature with the SDK.

For an independent executable or library use the [group broker](groups/README.md). Keep cooperative registrations and callback pointers inside their owner. Carry versioned methods and data across processes.

## Publish a plugin API

This example lives in a hypothetical captions plugin. Only that plugin needs to know what a track means. Dependents get an edit method. The owner keeps dispatch private.

```rust
use streaming_client_sdk::cooperative::{Binding, Registration, Transform};

#[derive(Default)]
pub struct Captions {
    lines: Transform<u8, String>,
}

impl Captions {
    pub fn edit(
        &mut self,
        binding: Binding<u8>,
        edit: impl Fn(&str) -> String + Send + Sync + 'static,
    ) -> Registration {
        self.lines.transform(binding, move |_, line| Some(edit(line)))
    }

    fn render(&self, track: u8, text: &str) -> String {
        let mut line = text.to_owned();
        self.lines.apply(&track, &mut line, |_, new| new.len() <= 128);
        line
    }
}
```

Use the matching `streaming_host_sdk::cooperative` import on the host. The shared code lives in [cooperative.rs](host/shared/cooperative.rs). The [working integration test](client/tests/participation.rs) resolves a publisher and two consumers, rejects an unrelated participant, scopes both edits to one track and withdraws one edit while keeping the other.

1. Publish a versioned API in `provides`. Consumers declare a direct [dependency](plugins.md) and a `stackable` claim such as `demo.captions.edit`. A claim is a scheduling declaration. The loader must independently check permissions and API compatibility.
2. After `Plan::resolve`, the trusted loader iterates `plan.bindings("demo.captions.edit", Some("captions"))`. Use the publisher's installed ID. For a host-defined operation use `None`. The iterator follows resolved order and excludes consumers without the direct import. Give the consumer a registration already bound to its verified identity and approved scope.
3. Build the point before sharing it. Use `binding.only(track)` to constrain a registration. Call `lease.revoke()` on withdrawal. A shared lease can retire a whole group. Dropping the returned handle alone keeps the registration active.
4. Dispatch from the owner at the actual operation. An empty point leaves existing behavior intact. The owner chooses which methods it exposes. Give a dependent only the callback surface it needs.

For an isolated host plugin, publish typed methods with [granted interfaces](host-plugins/owner-interfaces.md). Use `Hook::fold_confirmed` to combine only confirmed successful replies and keep the original answers for diagnostics. Use `Topic` for asynchronous data. A worker never receives a linked function pointer. For other language bindings see the [cooperative C endpoint](abi/cooperative.md) and [ordered middleware](abi/hooks.md).

## Choose how a point combines replies

| Owner's need | Registration | Rule |
| --- | --- | --- |
| Collect independent data | `Point::contribute`, `suggest` | `collect` keeps replies, `fold` runs the owner's reducer, `first` stops at the first valid proposal and `invoke` targets one contributor. |
| Change an existing value | `Transform::transform`, `decorate` | `apply` validates each edit before exposing it to the next participant. Decoration edits a copy. Use `cascade` for an edit with associated data. |
| Combine limits | `Constraints::constrain` | Start with owner bounds. Intersect valid proposals in order, skip disjoint ranges and clamp the highest-ranked accepted preference to the result. |
| Read without blocking the producer | `Observers::observe` | Each listener receives owned samples through its own bounded mailbox. A full mailbox loses that listener's sample. Use shared immutable buffers for large data. |
| Wrap a call | `Operation::before`, `after`, `around` | Outer handlers enter first and exit last. The continuation is single-use. Reserve around for trusted middleware that can short-circuit. |
| Fill missing behavior | `provide_default`, `fallback` | A default runs only when no base or replacement is selected. A fallback needs both an absent result and explicit per-call approval. Represent a real failure as `Some(Err(...))` to preserve it. |
| Replace a provider | `replace` | Overlapping replacements conflict. Separate keys can have different owners. Other points and middleware remain independent. |

Direct bindings use descending priority with stable ID ties. A point accepts up to 64 registrations. Observer queues accept 1 through 256 samples. Keep CPU and memory costs in mind for video. A slow synchronous transform delays the caller. Only use linked callbacks for trusted code. Ordinary point and observer callbacks quarantine unwinding panics. The owner and around/replacement code retain responsibility for their own errors and side effects. An executing callback cannot be interrupted. Check `Lease::missed` and `Lease::failures` for queue loss and rejected edits.

## Streaming integration

The embedding application assembles approved [ViewerHooks](client/src/participation.rs) and calls `streaming_client_runtime::install_viewer_hooks` once at startup in each participating process, including a separate audio process. On the host pass [HostHooks](host/src/participation.rs) to `Pairing::with_participation` before opening sessions. These are optional linked registrations. A package declaration alone cannot load code into the process. Existing exclusive provider ABIs continue to work.

| Operation | Where it runs and what can change |
| --- | --- |
| `audio.observe`, `audio.filter` | Decoded interleaved i16 PCM before output. Observers see original samples. Every filter must preserve block length. |
| `controller.observe`, `controller.transform` | Focused controller reports after local shortcuts, keyed by slot. Disconnects and synthetic focus releases remain under runtime control. |
| `feedback.transform` | Motor pairs keyed by effect kind. Stops and zero channels stay stopped. |
| `input.transform`, `input.shortcut` | Motion and scroll deltas, virtual keys via `key_transform`, and focused scancode/modifier chords. The first handler accepting a shortcut consumes it. Key releases use the destination saved at press time. |
| `video.observe`, `video.transform`, `video.viewport_transform`, `video.compose` | CPU planar pictures after the existing post-processing stack, in that order. A relative view edit must include both pixels and a valid normalized mapping. Hardware-only frames without a CPU picture bypass these callbacks. |
| `video.frame_proposal` | The first valid extra picture can use the midpoint of a free interval. An existing layer's schedule wins. Renderer readiness and the original deadline still apply. |
| `pacing.constraints`, `pacing.observe` | Queue horizon in microseconds within the runtime's 25 ms cap, submission outcomes and presentation feedback. |
| `transport.constraints`, `transport.observe` | Limit the GameStream request in kbit/s on supported codec steps. Observe frame arrival metadata without packet contents. |
| `encoder.configure`, `encoder.observe`, `encoder.roi` | Select low latency and intra refresh independently. Observe coded size, sequence, timestamp and keyframe status. Pass up to 16 distinct in-bounds quality rectangles with QP deltas from −12 to 12 to `EncoderSession::set_regions` before submission. Backends opt in to using them. |
| `application.launch_transform` | Fresh direct game launches only. Existing SDL hint types preserve target, generation, explicit settings and executable ownership. |
| `library.enrich`, `library.filter` | Edit the displayed title and order, then combine visibility filters. Launch preflight uses the pinned catalog. |
| `protocol.extend` | Use `streaming_host_sdk::client::extend` with a manifest and action callback, then `Pairing::with_client_extension`. Each extension retains the existing route and grant checks. |
| `ui.contribute` | The shell calls `ui_elements(surface)` and renders qualified IDs. `activate_ui_element(surface, id)` rechecks visibility and routes only to the contributing owner's `ui_action`. |

Signed endpoint plans also combine on the host. The per-channel audio minimum, per-slot maximum deadzone and minimum feedback caps are calculated from live grants. Relative pointer percentages multiply in registration order with rounding and a 1–200 percent bound after each step. Direct launch defaults combine by union. A retired generation loses all its plans. A revoked contributor loses only its own future effects.
