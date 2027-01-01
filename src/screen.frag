in vec2 v_px;
out vec4 o;
uniform vec2 u_res;
uniform vec2 u_from;      // точка снимка в начале координат
uniform float u_time;
uniform int u_mode;      // 0 выбор области, 1 водная сцена, 2 шторка возврата
uniform float u_wipe;    // 0..1
uniform float u_clear;   // 0..1, задний край волны внутри выбранного
uniform vec4 u_sel;      // x0 y0 x1 y1
uniform vec3 u_ripple;   // центр и время от удара
uniform float u_water;   // яркость бликов
uniform float u_bubbles; // 0 или 1
uniform sampler2D u_shot;

float unit() { return u_res.y / 1080.0; }

// Расстояние до наклонной кромки шторки: < 0 уже пройдено.
float edge(float wipe) {
    float skew = 0.42 * u_res.y;
    float x = v_px.x + (v_px.y / u_res.y) * skew;
    float span = u_res.x + skew + 520.0 * unit();
    return x - (wipe * span - 260.0 * unit());
}
vec3 tinted(vec3 c) { return clamp(u_tint * c, 0.0, 1.0); }
// Цветные полосы у кромки. a = 0 там, где полос нет.
vec4 bands(float d) {
    d /= unit();
    if (d > 0.0 && d < 14.0) return vec4(1.0);
    if (d > 14.0 && d < 120.0) return vec4(0.05, 0.62, 1.0, 1.0);
    if (d > 120.0 && d < 190.0) return vec4(0.01, 0.06, 0.30, 1.0);
    if (d > 204.0 && d < 214.0) return vec4(0.65, 0.95, 1.0, 1.0);
    return vec4(0.0);
}

vec3 selecting(vec3 shot) {
    // Выбранное шторка обходит, а по окну во весь экран прокатывается волной и сходит с него.
    if (v_px.x >= u_sel.x && v_px.y >= u_sel.y && v_px.x < u_sel.z && v_px.y < u_sel.w) {
        float back = edge(u_clear);
        if (u_clear >= 1.0 || back <= 0.0) return shot;
        vec4 tail = bands(back);
        if (tail.a > 0.0) return tinted(tail.rgb);
    }
    float d = edge(u_wipe);
    vec4 b = bands(d);
    if (b.a > 0.0) return tinted(b.rgb);
    if (d > 0.0) return shot;
    vec2 p = v_px / (190.0 * unit());
    vec3 c = tone(shot) * 0.86;
    c += tinted(vec3(0.10, 0.42, 0.75)) * caustic(p, u_time * 0.8) * 0.42 * u_water;
    float vy = v_px.y / u_res.y;
    return c * mix(1.0, 0.62, vy * vy);
}

vec3 ocean() {
    vec2 uv = v_px / u_res;
    vec2 p = v_px / unit();
    vec2 c = u_ripple.xy / unit();
    // Круги на воде от точки удара.
    vec2 rel = p - c;
    float r = length(rel), front = u_ripple.z * 1500.0;
    float wave = sin((r - front) * 0.035) * exp(-abs(r - front) * 0.0042) * exp(-u_ripple.z * 0.9);
    p += rel / max(r, 1.0) * wave * 26.0;

    vec3 col = mix(vec3(0.06, 0.55, 0.98), vec3(0.0, 0.08, 0.52), smoothstep(0.0, 0.95, uv.y));
    // Наклонные лучи сквозь толщу воды.
    float s = (p.x + p.y * 0.42) / 1920.0;
    float rays = sin(s * 19.0 + u_time * 0.5) * 0.5 + sin(s * 43.0 - u_time * 0.35) * 0.5;
    col += vec3(0.10, 0.28, 0.34) * smoothstep(0.15, 1.0, rays) * (1.0 - uv.y);
    col += vec3(0.38, 0.52, 0.40) * caustic(p / 260.0, u_time) * mix(0.95, 0.45, uv.y) * u_water;

    // Луна.
    vec2 m = p - vec2(u_res.x / unit() - 330.0, 270.0);
    float md = length(m);
    col += vec3(0.35, 0.6, 0.6) * exp(-max(md - 210.0, 0.0) * 0.011) * 0.7;
    vec2 mw = m + 22.0 * vec2(sin(m.y * 0.031), cos(m.x * 0.027));
    float sea = smoothstep(0.05, 0.75, sin(mw.x * 0.021 + 1.0) * cos(mw.y * 0.026 + 0.4));
    vec3 moon = mix(vec3(0.95, 1.0, 1.0), vec3(0.70, 0.91, 1.0), sea);
    col = mix(moon, col, smoothstep(208.5, 210.5, md));

    // Пузырьки.
    for (int k = 0; k < 2; k++) {
        float z = 130.0 + 120.0 * float(k);
        vec2 q = vec2(p.x, p.y + u_time * (150.0 + 90.0 * float(k))) / z;
        vec2 h = hash2(floor(q) + float(k) * 17.0);
        float rad = 0.03 + 0.07 * h.x;
        float bd = length(fract(q) - 0.2 - 0.6 * h);
        float ring = smoothstep(0.018, 0.0, abs(bd - rad)) + 0.18 * step(bd, rad);
        col += vec3(0.6, 0.85, 0.9) * ring * step(0.62, h.y) * 0.6 * u_bubbles;
    }
    col += vec3(0.5, 0.8, 0.9) * max(wave, 0.0) * 0.55;
    return tinted(col);
}

void main() {
    // При показе один к одному это ровно пиксель снимка, в уменьшенном окне — сглаженный.
    vec3 shot = texture(u_shot, (v_px + u_from) / vec2(textureSize(u_shot, 0))).rgb;
    if (u_mode == 0) o = vec4(selecting(shot), 1.0);
    else if (u_mode == 1) o = vec4(ocean(), 1.0);
    else {
        float d = edge(u_wipe);
        vec4 b = bands(d);
        if (b.a > 0.0) o = vec4(tinted(b.rgb), 1.0);
        else if (d <= 0.0) o = vec4(shot, 1.0);
        else discard;
    }
}
