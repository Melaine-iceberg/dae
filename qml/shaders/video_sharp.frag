#version 440
// High-quality real-time video scaling and sharpening pass for `MediaPreview.qml`.
//
// Qt Multimedia's default `VideoOutput` uses single-tap bilinear filtering with
// no mipmaps, which softens downscaled 1080p/4K clips and blurs upscaled
// 480p/720p clips. This shader pairs a mipmapped `ShaderEffectSource` capture
// with two paths:
// - Downscale / near-1:1 (`mode < 0.5`): trilinear mipmap sampling + output-space
//   AMD FidelityFX CAS (Contrast Adaptive Sharpening) to restore micro-contrast
//   without ringing halos.
// - Upscale (`mode >= 0.5`): 9-tap separable bilinear Catmull-Rom bicubic
//   reconstruction blended with subtle CAS.
//
// Transparent letterbox margins produced by `VideoOutput.PreserveAspectFit`
// keep zero alpha so no dark border fringe leaks into the video edges.

layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    vec2 srcSize;     // capture texture size in pixels
    vec2 outSize;     // rendered surface size in physical device pixels
    float sharpness;  // 0.0 (off) .. 1.0 (strong)
    float mode;       // 0.0 = downscale / 1:1 (mipmap + CAS), 1.0 = upscale (Catmull-Rom + CAS)
};

layout(binding = 1) uniform sampler2D source;

vec3 safeUnpremul(vec4 texel)
{
    return texel.a > 1e-4 ? clamp(texel.rgb / texel.a, 0.0, 1.0) : vec3(0.0);
}

vec3 sampleCatmullRom(vec2 uv, vec2 texSize)
{
    vec2 invSize = 1.0 / max(texSize, vec2(1.0));
    vec2 halfPx = 0.5 * invSize;
    vec2 maxUv = vec2(1.0) - halfPx;

    vec2 samplePos = uv * texSize;
    vec2 texPos1 = floor(samplePos - 0.5) + 0.5;
    vec2 f = samplePos - texPos1;

    vec2 w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    vec2 w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    vec2 w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    vec2 w3 = f * f * (-0.5 + 0.5 * f);

    vec2 w12 = w1 + w2;
    vec2 offset12 = w2 / max(w12, vec2(1e-5));

    vec2 p0 = clamp((texPos1 - 1.0) * invSize, halfPx, maxUv);
    vec2 p3 = clamp((texPos1 + 2.0) * invSize, halfPx, maxUv);
    vec2 p12 = clamp((texPos1 + offset12) * invSize, halfPx, maxUv);

    vec4 s00 = textureLod(source, vec2(p0.x,  p0.y),  0.0);
    vec4 s10 = textureLod(source, vec2(p12.x, p0.y),  0.0);
    vec4 s20 = textureLod(source, vec2(p3.x,  p0.y),  0.0);
    vec4 s01 = textureLod(source, vec2(p0.x,  p12.y), 0.0);
    vec4 s11 = textureLod(source, vec2(p12.x, p12.y), 0.0);
    vec4 s21 = textureLod(source, vec2(p3.x,  p12.y), 0.0);
    vec4 s02 = textureLod(source, vec2(p0.x,  p3.y),  0.0);
    vec4 s12 = textureLod(source, vec2(p12.x, p3.y),  0.0);
    vec4 s22 = textureLod(source, vec2(p3.x,  p3.y),  0.0);

    vec3 result = vec3(0.0);
    result += safeUnpremul(s00) * w0.x  * w0.y;
    result += safeUnpremul(s10) * w12.x * w0.y;
    result += safeUnpremul(s20) * w3.x  * w0.y;
    result += safeUnpremul(s01) * w0.x  * w12.y;
    result += safeUnpremul(s11) * w12.x * w12.y;
    result += safeUnpremul(s21) * w3.x  * w12.y;
    result += safeUnpremul(s02) * w0.x  * w3.y;
    result += safeUnpremul(s12) * w12.x * w3.y;
    result += safeUnpremul(s22) * w3.x  * w3.y;
    return clamp(result, 0.0, 1.0);
}

void main()
{
    vec4 centerSample = texture(source, qt_TexCoord0);
    float alpha = centerSample.a;
    if (alpha < 0.01) {
        fragColor = vec4(0.0);
        return;
    }

    vec3 c;
    vec2 stepUv;
    float localSharp = clamp(sharpness, 0.0, 1.0);
    bool upscale = mode >= 0.5;

    if (upscale) {
        c = sampleCatmullRom(qt_TexCoord0, srcSize);
        stepUv = 1.0 / max(srcSize, vec2(1.0));
        localSharp *= 0.65;
    } else {
        c = safeUnpremul(centerSample);
        stepUv = 1.0 / max(outSize, vec2(1.0));
    }

    if (localSharp > 0.001) {
        vec2 halfPx = 0.5 / max(srcSize, vec2(1.0));
        vec2 maxUv = vec2(1.0) - halfPx;

        vec4 tn = texture(source, clamp(qt_TexCoord0 + vec2(0.0, -stepUv.y), halfPx, maxUv));
        vec4 ts = texture(source, clamp(qt_TexCoord0 + vec2(0.0,  stepUv.y), halfPx, maxUv));
        vec4 tw = texture(source, clamp(qt_TexCoord0 + vec2(-stepUv.x, 0.0), halfPx, maxUv));
        vec4 te = texture(source, clamp(qt_TexCoord0 + vec2( stepUv.x, 0.0), halfPx, maxUv));

        // Skip sharpening right on the transparent letterbox boundary so the
        // black/transparent bars never pull down edge luminance.
        if (tn.a > 0.9 && ts.a > 0.9 && tw.a > 0.9 && te.a > 0.9) {
            vec3 n = safeUnpremul(tn);
            vec3 s = safeUnpremul(ts);
            vec3 w = safeUnpremul(tw);
            vec3 e = safeUnpremul(te);

            vec3 mn = min(min(n, s), min(w, min(e, c)));
            vec3 mx = max(max(n, s), max(w, max(e, c)));
            vec3 amp = clamp(min(mn, 1.0 - mx) / max(mx, vec3(1e-4)), 0.0, 1.0);
            amp = sqrt(amp);
            float peak = -1.0 / mix(8.0, 5.0, localSharp);
            vec3 wt = amp * peak;
            c = clamp((c + wt * (n + s + w + e)) / (1.0 + 4.0 * wt), 0.0, 1.0);
        }
    }

    fragColor = vec4(c * alpha, alpha) * qt_Opacity;
}
