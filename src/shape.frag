in vec2 v_uv;
in vec4 v_color;
flat in int v_mode;
out vec4 o;
uniform sampler2D u_shot;
uniform sampler2D u_glyphs;
uniform sampler2D u_thumbs;
void main() {
    vec4 shot = texture(u_shot, v_uv);
    vec4 thumb = texture(u_thumbs, v_uv);
    float glyph = texture(u_glyphs, v_uv).r;
    if (v_mode == 0) o = v_color;                                   // заливка
    else if (v_mode == 1) o = vec4(v_color.rgb, v_color.a * glyph); // текст
    else if (v_mode == 2) o = vec4(shot.rgb, v_color.a);            // снимок
    else if (v_mode == 4) o = vec4(thumb.rgb, v_color.a);           // миниатюра
    else o = vec4(tone(shot.rgb) * 0.86 + v_color.rgb, v_color.a);  // осколок
}
