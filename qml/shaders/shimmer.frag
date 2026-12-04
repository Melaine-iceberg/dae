#version 440
// A skeleton placeholder bar: a rounded plate swept by one soft highlight.
//
// Qt 6 refuses inline GLSL in a `ShaderEffect`, so this is baked to `.qsb` by
// Qt Shader Tools' `qsb` at build time (`apps/dae/build.rs`, `bake_shaders`)
// and mounted next to the QML that resolves it. Every uniform below is a
// property of `Shimmer.qml`; Qt matches them by name against this block, which
// is why the block has to keep Qt's own `qt_Matrix` / `qt_Opacity` entries.

layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    vec4 base;          // resting plate colour
    vec4 highlight;     // the sweep's colour
    float plateWidth;   // device pixels
    float plateHeight;  // device pixels
    float cornerRadius; // device pixels
    float phase;        // sweep position: -sweep … 1 + sweep
    float sweep;        // half-width of the band, in plate widths
};

float roundedBox(vec2 p, vec2 halfSize, float r)
{
    vec2 q = abs(p) - halfSize + r;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

void main()
{
    vec2 size = vec2(plateWidth, plateHeight);
    vec2 p = (qt_TexCoord0 - 0.5) * size;
    float d = roundedBox(p, size * 0.5, cornerRadius);
    // One device pixel of antialiasing on the silhouette, so the bar stays
    // crisp at any device pixel ratio without a clip item.
    float mask = clamp(0.5 - d, 0.0, 1.0);

    // A slightly diagonal band, so the sweep does not read as a vertical bar.
    float t = qt_TexCoord0.x + (qt_TexCoord0.y - 0.5) * 0.3;
    float band = clamp(1.0 - abs(t - phase) / max(sweep, 0.001), 0.0, 1.0);
    band = band * band * (3.0 - 2.0 * band);

    fragColor = vec4(mix(base.rgb, highlight.rgb, band), mask) * qt_Opacity;
}
