in vec2 v_uv;
in vec4 v_color;
flat in int v_mode;
out vec4 o;
uniform sampler2D u_shot;
uniform sampler2D u_glyphs;
uniform sampler2D u_thumbs;

// Уменьшенный снимок, сглаженный кубическим сплайном: четыре пробы вместо шестнадцати.
vec3 blurred(vec2 uv, float level) {
    vec2 size = vec2(textureSize(u_shot, int(level)));
    vec2 p = uv * size - 0.5, f = fract(p), b = floor(p) + 0.5, a = 1.0 - f;
    vec2 w0 = a * a * a / 6.0, w3 = f * f * f / 6.0;
    vec2 w1 = (3.0 * f * f * f - 6.0 * f * f + 4.0) / 6.0, w2 = 1.0 - w0 - w1 - w3;
    vec2 near = w0 + w1, far = w2 + w3;
    vec2 n = (b - 1.0 + w1 / near) / size, m = (b + 1.0 + w3 / far) / size;
    vec3 top = mix(textureLod(u_shot, vec2(m.x, n.y), level).rgb, textureLod(u_shot, n, level).rgb, near.x);
    vec3 low = mix(textureLod(u_shot, m, level).rgb, textureLod(u_shot, vec2(n.x, m.y), level).rgb, near.x);
    return mix(low, top, near.y);
}

void main() {
    vec4 shot = texture(u_shot, v_uv);
    vec4 thumb = texture(u_thumbs, v_uv);
    float glyph = texture(u_glyphs, v_uv).r;
    if (v_mode == 0) o = v_color;                                   // заливка
    else if (v_mode == 1) o = vec4(v_color.rgb, v_color.a * glyph); // текст
    else if (v_mode == 2) o = vec4(shot.rgb, v_color.a);            // снимок
    else if (v_mode == 5) o = vec4(blurred(v_uv, v_color.r), v_color.a); // размытие
    else if (v_mode == 4) o = vec4(thumb.rgb, v_color.a);           // миниатюра
    else o = vec4(tone(shot.rgb) * 0.86 + v_color.rgb, v_color.a);  // осколок
}
