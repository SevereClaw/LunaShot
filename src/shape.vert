#version 330 core
layout(location = 0) in vec3 a_pos;    // пиксели x, y и w для перспективы
layout(location = 1) in vec2 a_uv;
layout(location = 2) in vec4 a_color;
layout(location = 3) in float a_mode;
uniform vec2 u_res;
out vec2 v_uv;
out vec4 v_color;
flat out int v_mode;
void main() {
    vec2 n = vec2(a_pos.x / u_res.x * 2.0 - 1.0, 1.0 - a_pos.y / u_res.y * 2.0);
    gl_Position = vec4(n * a_pos.z, 0.0, a_pos.z);
    v_uv = a_uv;
    v_color = a_color;
    v_mode = int(a_mode + 0.5);
}
