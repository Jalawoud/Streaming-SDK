// Shared by the GL, Vulkan and D3D11 presenters. The GL/C and HLSL
// builds stringify the very same functions as Vulkan's shader compiler.
// effectSource samples a clamped normalized coordinate in display RGB.
#ifndef STREAMING_EFFECT_BLOCK
#define STREAMING_EFFECT_BLOCK(x) x
#endif
STREAMING_EFFECT_BLOCK(
vec3 effectPicture(vec2 uv, vec2 inputSize, vec2 targetSize, float sharp, float deband) {
    vec2 at = uv;
    if (sharp > 0.0) {
        vec2 p = uv * inputSize - 0.5;
        vec2 f = fract(p);
        vec2 refined = (floor(p) + f * f * (3.0 - 2.0 * f) + 0.5) / inputSize;
        at = mix(uv, refined, step(inputSize + 0.5, targetSize));
    }
    vec3 center = effectSource(at);
    if (deband <= 0.0) return center;
    vec2 x = vec2(2.0 / inputSize.x, 0.0);
    vec2 y = vec2(0.0, 2.0 / inputSize.y);
    vec3 a = effectSource(at - x);
    vec3 b = effectSource(at + x);
    vec3 c = effectSource(at - y);
    vec3 d = effectSource(at + y);
    vec3 delta = max(max(abs(a - center), abs(b - center)), max(abs(c - center), abs(d - center)));
    if (max(max(delta.x, delta.y), delta.z) > deband / 255.0) return center;
    return (a + b + c + d + center) * 0.2;
}

float bayerCell(vec2 pixel) {
    vec2 bit = fract(pixel * 0.5) * 2.0;
    return 2.0 * abs(bit.x - bit.y) + bit.y;
}

vec3 effectDither(vec3 rgb, vec2 position, float amplitude, float codes) {
    if (amplitude <= 0.0) return rgb;
    vec2 p = floor(position);
    float order = 4.0 * bayerCell(p) + bayerCell(floor(p * 0.5));
    return rgb + ((order + 0.5) / 16.0 - 0.5) * (amplitude / codes);
}
)
#undef STREAMING_EFFECT_BLOCK
