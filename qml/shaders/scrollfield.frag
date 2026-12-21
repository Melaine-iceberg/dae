#version 440
// A scroll field: a horizontal strip of values laid on a cylinder, with the
// selected value at the centre.
//
// `ScrollField.qml` renders the whole strip flat into a live
// `ShaderEffectSource` and hands it here; this pass bends it round a cylinder
// so values to the side recede, shrink and fade, and paints the selection
// frame. Without it the field degrades to a flat strip with the same fade done
// in QML, so every uniform below has a meaning in both modes.
//
// The strip is rendered at device resolution (`texWidth`/`texHeight` are
// device pixels) so the centre value, which the cylinder leaves unstretched,
// stays as crisp as the flat rendering would be.

layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float texWidth;      // the field's width in device pixels
    float texHeight;     // the field's height in device pixels
    float sourceWidth;   // the grabbed strip's width, device pixels
    float sourceHeight;  // the grabbed strip's height, device pixels
    float radius;        // cylinder radius, device pixels
    float edgeFade;      // where the strip starts fading, 0..1 of the half-width
    float frameWidth;    // the selection frame's width, device pixels
    float frameHeight;   // … and its height
    float frameRadius;   // … and its corner radius
    vec4 frameColor;     // the selection frame's colour
    float highlight;     // frame strength; 0 disables it
};

layout(binding = 1) uniform sampler2D source;

float roundedBox(vec2 p, vec2 halfSize, float r)
{
    vec2 q = abs(p) - halfSize + r;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

void main()
{
    vec2 px = qt_TexCoord0 * vec2(texWidth, texHeight);
    vec2 screenCentre = vec2(texWidth, texHeight) * 0.5;
    vec2 sourceCentre = vec2(sourceWidth, sourceHeight) * 0.5;

    // Position along the visible half-width, -1 … 1.
    float across = (px.x - screenCentre.x) / (texWidth * 0.5);

    // The cylinder: a point at angle `theta` on a cylinder of radius `radius`
    // sits at `radius * sin(theta)` across the view, so the strip's own
    // coordinate is recovered with `asin`. Near the centre `asin` is the
    // identity, which is why the selected value is undistorted; toward the
    // edges it compresses, which is the drum look.
    float halfSpan = texWidth * 0.5;
    float ratio = clamp(across, -1.0, 1.0) * halfSpan / max(radius, 1.0);
    float theta = asin(clamp(ratio, -1.0, 1.0));
    float sourceX = sourceCentre.x + theta * radius;

    // The receding side of the cylinder turns away, so it shrinks vertically
    // as well: `cos(theta)` is how much of its height still faces the viewer.
    float facing = cos(theta);
    float sourceY = sourceCentre.y
        + (px.y - screenCentre.y) / max(facing, 0.05);

    // The source texture can be wider than the field (a narrow menu still
    // needs values beyond its edges). Anything the mapping or the vertical
    // squeeze pushes outside the texture is not drawn; clamping it would
    // smear the edge glyph across the cylinder.
    float inside = step(0.0, sourceX) * step(sourceX, sourceWidth)
        * step(0.0, sourceY) * step(sourceY, sourceHeight);
    vec4 strip = texture(source,
        vec2(sourceX / max(sourceWidth, 1.0),
             sourceY / max(sourceHeight, 1.0))) * inside;

    // Fade toward the rim, so the strip ends rather than being cut off.
    // `smoothstep` needs edge0 < edge1; reversing the edges is undefined in
    // GLSL and left the rim opaque on D3D11.
    float fade = 1.0 - smoothstep(max(edgeFade, 0.001), 1.0, abs(across));
    // The strip texture is premultiplied, so the falloff has to scale its
    // colour and alpha together; scaling alpha alone leaves side values
    // additive-bright against the plate.
    strip *= fade * mix(0.35, 1.0, facing);

    // The selection frame sits in screen space, not on the cylinder: it marks
    // the slot the centre value occupies and must not bend with it.
    vec2 frameHalf = vec2(frameWidth, frameHeight) * 0.5;
    float d = roundedBox(px - screenCentre, frameHalf, frameRadius);
    // A one-device-pixel ring on the frame's edge.
    float ring = clamp(0.5 - abs(d), 0.0, 1.0);
    float fill = clamp(0.5 - d, 0.0, 1.0);

    vec3 color = strip.rgb;
    float alpha = strip.a;
    // The frame tints the slot behind the value, then strokes its edge.
    // Both overlays are composited premultiplied, like the strip itself;
    // `frameColor` is a plain QColor uniform (unpremultiplied).
    float fillAlpha = fill * highlight * 0.12 * frameColor.a;
    color = frameColor.rgb * fillAlpha + color * (1.0 - fillAlpha);
    alpha = fillAlpha + alpha * (1.0 - fillAlpha);
    float ringAlpha = ring * highlight * frameColor.a;
    color = frameColor.rgb * ringAlpha + color * (1.0 - ringAlpha);
    alpha = ringAlpha + alpha * (1.0 - ringAlpha);

    fragColor = vec4(color, alpha) * qt_Opacity;
}
