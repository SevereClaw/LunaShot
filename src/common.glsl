#version 330 core
uniform mat3 u_tint; // поворот оттенка из настроек
// Двухцветная «тёмная» версия экрана: яркость -> тёмно-синий .. лазурь.
vec3 tone(vec3 c) {
    float l = dot(c, vec3(0.299, 0.587, 0.114));
    l = l * 0.82 + 0.03;
    vec3 a = vec3(0.004, 0.025, 0.13);
    vec3 b = vec3(0.02, 0.21, 0.80);
    vec3 d = vec3(0.36, 0.80, 1.0);
    return clamp(u_tint * (l < 0.5 ? mix(a, b, l * 2.0) : mix(b, d, l * 2.0 - 1.0)), 0.0, 1.0);
}
vec2 hash2(vec2 p) {
    p = vec2(dot(p, vec2(127.1, 311.7)), dot(p, vec2(269.5, 183.3)));
    return fract(sin(p) * 43758.5453);
}
// Подвижные ячейки Вороного: 1 на границе, 0 внутри.
float web(vec2 p, float t) {
    vec2 n = floor(p), f = fract(p);
    float d1 = 8.0, d2 = 8.0;
    for (int j = -1; j <= 1; j++)
        for (int i = -1; i <= 1; i++) {
            vec2 g = vec2(i, j);
            vec2 o = 0.5 + 0.42 * sin(t * 1.1 + 6.2831 * hash2(n + g));
            float d = length(g + o - f);
            if (d < d1) { d2 = d1; d1 = d; } else if (d < d2) d2 = d;
        }
    return 1.0 - clamp(d2 - d1, 0.0, 1.0);
}
// Блики на воде: два слоя гасят друг друга, и сетка рвётся на мягкие штрихи.
float caustic(vec2 p, float t) {
    p.y *= 1.55; // поверхность видна под углом
    p += 0.22 * vec2(sin(p.y * 1.7 + t), cos(p.x * 1.5 - t * 0.8));
    float a = web(p, t), b = web(p * 0.63 + 5.3, -t * 0.8);
    return pow(a, 4.0) * pow(b, 2.0);
}
