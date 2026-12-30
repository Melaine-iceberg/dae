#version 440

layout(location = 0) in vec2 vTexCoord;
layout(location = 1) in vec2 vLocalPos;

layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float width;
    float height;
    float radius;
    float dpr;
};

layout(binding = 1) uniform sampler2D tex;

float roundedBox(vec2 p, vec2 halfSize, float r)
{
    vec2 q = abs(p) - halfSize + r;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

void main()
{
    vec2 size = vec2(max(width, 1.0), max(height, 1.0));
    float r = clamp(radius, 0.0, min(size.x, size.y) * 0.5);
    float coverage = 1.0;
    if (r > 0.0) {
        float d = roundedBox(vLocalPos - size * 0.5, size * 0.5, r) * max(dpr, 1.0);
        coverage = clamp(0.5 - d, 0.0, 1.0);
    }
    vec4 color = texture(tex, vTexCoord);
    fragColor = color * (coverage * qt_Opacity);
}
