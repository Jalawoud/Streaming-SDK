# Independent decoder selection

[policy.c](policy.c) implements a startup policy for `video-decode/1`. The viewer owns the decoder and graphics device. The policy can narrow the allowed backend classes without receiving a device path, handle, command buffer, compressed packet or picture. No per-frame exchange with the policy is required.

## Build and choose the example

Use a disposable package of the Linux or Windows GNU client. Keep sandboxing enabled. From the SDK root, compile one library and copy [video-decode.policy.json](video-decode.policy.json) beside it in the backend's `core-plugins` directory.

```sh
cc -std=c11 -O2 -shared -fPIC -Iclient/include client/examples/decoder/policy.c -o core.video-decode.policy.so
# Windows GNU
gcc -std=c11 -O2 -shared -static-libgcc -Iclient/include client/examples/decoder/policy.c -o core.video-decode.policy.dll
```

Select **Decoder selection** if another package also claims video decoding. Run `tsuki plugins check-media` to verify the table. Preflight opens no device. Change **Allowed decoders** before opening a new stream.

| Setting | Behavior |
| --- | --- |
| Adaptive | Prefer permitted software at up to 60 million pixels per second. Otherwise keep the viewer's offer. |
| Follow viewer | Keep the offer unchanged. |
| Hardware only | Require an offered hardware backend. Stop if none produces a frame. |
| Software only | Require an offered software decoder. Never probe a graphics device for decoding. |

Linux H.264 playback offers VA-API when the application has requested `--vaapi`, an explicit `--vaapi=/dev/dri/renderD…` or `--decoder=hardware`. A policy alone cannot trigger DRM probing. A named node cannot be replaced by another. On Windows the viewer can offer D3D11VA. The resident PyroWave decoder requires hardware. A particular offer depends on the negotiated profile, application build and caller requirements.

## Implement the operation

1. Declare `"decoderPlan":true` on a dedicated binding and use its own artifact. Export a [StreamingDecodePolicyV1](../../include/media_provider.h) with the v1 table prefix, complete size and only `STREAMING_DECODE_POLICY`. Set `open`, `close` and `choose`. Leave all codec callbacks null.
2. Read the negotiated format and settings during `open`. Return a nonzero subset of the offered bits from `choose`. Software is 1 and hardware is 2. A value of 3 permits hardware first and software recovery. Zero declines. Unknown or unoffered bits, a short table, a missing grant or an invalid worker response stop this selection.
3. The viewer checks the selected binding and the `decoder-plan` permission, opens one of its permitted backends and verifies actual output. Revoking the activation prevents subsequent sends, queued output and recovery. A software retry needs a fresh independent picture. Reopening negotiates a new plan.

The legacy isolated packet decoder receives compressed units and returns software planar frames. Keep that interface for custom software codecs. This extension is for selecting linked implementations. It cannot install a driver or submit custom GPU work.

The [C manager example](select.c) calls `streaming_plugins_decoder_plan` on an active claim. [Language bindings](../../../abi/native.md) expose `native.media.decoder_plan`. Standalone managers execute trusted native code. Use the viewer runtime for SDK User isolation.

## Verify execution

The [test script](../../../runtime/tests/test-decoder-policy.py) copies the backend to a private temporary directory, builds the example once and compares trusted and isolated modes using the SDK's 60 bundled H.264 access units at 3840×2160. It checks incompatible choices before opening hardware and hashes actual planar output. `--hardware` additionally requires 60 acquired and released hardware outputs. These runs use no window, stream or installed profile. On Linux, substitute the approved render node.

```sh
python3 -B runtime/tests/test-decoder-policy.py /path/to/streaming-client
python3 -B runtime/tests/test-decoder-policy.py /path/to/streaming-client --hardware --vaapi=/dev/dri/renderD129
python3 -B runtime/tests/test-decoder-policy.py /path/to/streaming-client --hardware --vaapi=/dev/dri/renderD129 --effects
python -B runtime/tests/test-decoder-policy.py C:/path/to/streaming-client.exe --hardware
```

On Linux `--effects` additionally opens two [cooperating drawing plans](../draw/README.md#combine-independent-sampling-plans) on an offscreen desktop GL presenter. This checks hardware decode, matching renderer input, moving frames and submissions. Use the [separate pixel tests](../draw/README.md#verification) to verify the final shaders. For the C manager check add `--manager-lib /path/to/libstreaming_client_plugins.so`.

On Windows, the [combined D3D11 example](../draw/README.md#windows-migration-from-decoded-video-to-cooperative-plans) checks the decoder policy and two independent drawing plans together, including AppContainer output pixels after a live setting change and revocation.

The runtime tests cover malformed choices, stale activations, per-frame policy traffic and recovery after an injected output failure. The VA-API test uses SDL dummy presentation.

```sh
cargo test --locked --manifest-path runtime/Cargo.toml --lib -- isolated_decoder_policy --ignored --nocapture --test-threads=1
SDL_VIDEODRIVER=dummy SDL_AUDIODRIVER=dummy MOONLIGHT_TEST_RENDER_NODE=/dev/dri/renderD129 \
  cargo test --locked --manifest-path runtime/Cargo.toml --lib -- isolated_decoder_vaapi_recovery --ignored --nocapture --test-threads=1
```
