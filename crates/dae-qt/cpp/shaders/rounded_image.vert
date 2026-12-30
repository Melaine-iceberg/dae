#version 440

layout(location = 0) in vec2 aVertex;
layout(location = 1) in vec2 aTexCoord;
layout(location = 2) in vec2 aLocalPos;

layout(location = 0) out vec2 vTexCoord;
layout(location = 1) out vec2 vLocalPos;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float width;
    float height;
    float radius;
    float dpr;
};

out gl_PerVertex { vec4 gl_Position; };

void main()
{
    gl_Position = qt_Matrix * vec4(aVertex, 0.0, 1.0);
    vTexCoord = aTexCoord;
    vLocalPos = aLocalPos;
}
