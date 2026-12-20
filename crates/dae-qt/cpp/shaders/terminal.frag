#version 440

layout(location = 0) in vec2 vTexCoord;
layout(location = 1) in vec4 vColor;

layout(location = 0) out vec4 fragColor;

layout(binding = 1) uniform sampler2D atlas;

void main()
{
    // The atlas stores premultiplied white glyph coverage; vColor is the
    // premultiplied foreground colour. Multiplying both keeps the result
    // premultiplied for the One / OneMinusSrcAlpha pipeline.
    float coverage = texture(atlas, vTexCoord).a;
    fragColor = vColor * coverage;
}
