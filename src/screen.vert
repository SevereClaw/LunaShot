#version 330 core
uniform vec2 u_res;
out vec2 v_px;
void main() {
    vec2 p = vec2((gl_VertexID << 1) & 2, gl_VertexID & 2);
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
    v_px = vec2(p.x, 1.0 - p.y) * u_res;
}
