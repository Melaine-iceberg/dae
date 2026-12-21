#version 440
// A glass plate's one compositing pass: the blurred scene, clipped to the
// plate's rounded corner by an SDF, with an edge light and dither on top.
//
// This replaces the `maskGrab` texture and the second `MultiEffect` in
// `Glass.qml`. The mask is computed here as rounded-rectangle coverage, which
// saves one offscreen texture and one full-screen pass.
//
// Sampling stays identical to the old path. The texture is the whole expanded
// backdrop (plate plus blur margin) and the plate sits at `originX`/`originY`
// inside it, so `qt_TexCoord0` samples `source` unchanged and only the
// coverage differs from the old mask — that is what the pixel comparison
// checks before `Glass.qml` is switched over.

layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float texWidth;      // the expanded backdrop's width, device pixels
    float texHeight;     // the expanded backdrop's height, device pixels
    float originX;       // the plate's top-left inside that texture
    float originY;
    float plateWidth;    // the plate, device pixels
    float plateHeight;
    float cornerRadius;  // the plate's corner, device pixels
    vec4 edgeColor;      // the caught light on the edge
    float edgeTop;       // edge light strength at the top edge
    float edgeBottom;    // … and at the bottom edge
    float dither;        // dither amplitude in LSB; 0 disables it
};

// Binding 1 is Qt's first texture slot: the uniform buffer above owns binding
// 0, and `ShaderEffect` hands `source` to the next free one.
layout(binding = 1) uniform sampler2D source;

float roundedBox(vec2 p, vec2 halfSize, float r)
{
    vec2 q = abs(p) - halfSize + r;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

// Stateless hash keyed on the device pixel, so a resting plate never flickers:
// the same pixel always draws the same offset, and only a moving plate reshuffles.
float hash(vec2 p)
{
    vec3 p3 = fract(vec3(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

void main()
{
    vec2 px = qt_TexCoord0 * vec2(texWidth, texHeight);
    vec2 size = vec2(plateWidth, plateHeight);
    vec2 p = px - vec2(originX, originY) - size * 0.5;
    float d = roundedBox(p, size * 0.5, cornerRadius);

    // One device pixel of antialiasing on the silhouette; nothing outside it.
    float coverage = clamp(0.5 - d, 0.0, 1.0);

    vec4 blurred = texture(source, qt_TexCoord0);

    // ±0.5 LSB of noise breaks the banding a wide blur leaves on a gradient.
    // The texture is premultiplied, so this rides on `blurred.rgb` as-is.
    float noise = hash(px) - 0.5;
    vec3 color = blurred.rgb + vec3(noise * dither / 255.0);

    // Edge light: a one-device-pixel stroke just inside the rounded edge,
    // fading from `edgeTop` at the top to `edgeBottom` at the bottom. The old
    // top-highlight rectangle was straight across the corner, which read as a
    // bar sitting on a round plate; the SDF stroke follows the corner.
    float band = clamp(1.0 + d, 0.0, 1.0);
    float along = clamp(p.y / max(plateHeight, 1.0) + 0.5, 0.0, 1.0);
    float strength = mix(edgeTop, edgeBottom, along) * band;
    color = mix(color, edgeColor.rgb * blurred.a, strength);

    // Coverage multiplies both channels: the input is premultiplied, so the
    // output has to stay premultiplied for the blend to land where it did.
    fragColor = vec4(color, blurred.a) * coverage * qt_Opacity;
}
