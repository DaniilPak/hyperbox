// The glass dome of AliasScene: it bends the picture behind it, takes a little of the accent, and
// draws its rim, its highlight and its base. Coordinates are the units of the 128-unit brand grid.
#version 440
layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float unit;     // pixels of the screen in one unit
    vec2 origin;    // the unit at the picture's top left corner
    vec2 span;      // the picture's size in units
    float rise;     // 0: under the ground, 1: the dome stands
    float dark;     // 1 on a dark theme
    vec2 hit;       // where a card passes the glass
    float hitTime;  // seconds since it did; less than 0: no ripple
    vec2 card;      // the card under the glass: its middle (y) and half its width
    vec4 rim;
};
layout(binding = 1) uniform sampler2D source;

const vec2 middle = vec2(64.0, 66.0);
const float radius = 80.0;
const vec3 tint = vec3(0.42, 0.36, 1.0);

vec3 picture(vec2 p) { return texture(source, (p - origin) / span).rgb; }

// The distance to the outline: half a circle, straight sides, and half an ellipse as the base.
float outline(vec2 p) {
    p.y += 74.0 * (1.0 - rise);
    vec2 q = p - middle;
    if (q.y < 0.0) return length(q) - radius;
    if (q.y < 32.0) return abs(q.x) - radius;
    vec2 m = vec2(q.x / radius, (q.y - 32.0) / 46.0);
    float l = length(m);
    return (l - 1.0) * l / max(length(vec2(m.x / radius, m.y / 46.0)), 0.0001);
}
vec2 outward(vec2 p) {
    const float e = 0.35;
    return normalize(vec2(outline(p + vec2(e, 0.0)) - outline(p - vec2(e, 0.0)),
                          outline(p + vec2(0.0, e)) - outline(p - vec2(0.0, e))) + 0.00001);
}
float line(float d, float w) {
    return 1.0 - smoothstep(max(0.0, w - 0.55 / unit), w + 1.1 / unit, abs(d));
}
float arc(float a, float c, float w) {
    return 1.0 - smoothstep(w * 0.25, w, abs(mod(a - c + 3.14159, 6.28318) - 3.14159));
}

void main() {
    vec2 p = origin + qt_TexCoord0 * span;
    vec3 back = picture(p);
    float d = outline(p);
    // The shadow on the ground.
    float shade = (1.0 - smoothstep(-6.0, 26.0, outline(p - vec2(0.0, 9.0)))) * step(0.0, d + 1.0);
    back *= 1.0 - shade * smoothstep(80.0, 136.0, p.y) * rise * mix(0.075, 0.26, dark);
    float inside = (1.0 - smoothstep(-0.6, 0.6, d * unit)) * smoothstep(0.0, 0.55, rise);
    vec3 color = back;
    if (inside > 0.002) {
        vec2 g = outward(p);
        float light = dot(g, normalize(vec2(-0.55, -0.84)));
        vec2 q = p + vec2(0.0, 46.0 * (1.0 - rise)) - middle;
        float r = min(q.y < 0.0 ? length(q) / radius : abs(q.x) / radius, 1.0);
        color = picture(p - g * pow(r, 9.0) * 3.15);
        color = mix(color, tint, 0.3 * (0.05 + 0.30 * pow(r, 6.0)));
        color = mix(color, rim.rgb, pow(r, 14.0) * 0.30);
        // The highlight at the left, which leaves the card's text alone.
        float around = q.y < 0.0 ? atan(q.y, q.x) : -3.14159;
        float streak = (1.0 - smoothstep(0.0, 0.03, abs(r - 0.84) - 0.026))
            * (q.y < 0.0 ? arc(around, -2.75, 0.95)
                         : step(q.x, 0.0) * 0.88 * (1.0 - smoothstep(0.0, 34.0, q.y)));
        float text = smoothstep(-card.y - 8.0, -card.y - 2.0, -abs(p.x - 64.0))
            * (1.0 - smoothstep(12.0, 18.0, abs(p.y - card.x)));
        color += streak * mix(0.8, 0.36, dark) * (1.0 - text);
        // The base: its back edge and its front edge.
        float e = (length(vec2(q.x / radius, (q.y - 32.0) / 46.0)) - 1.0) * 46.0;
        color = mix(color, rim.rgb, line(e + 1.2, 0.5) * 0.24 * (1.0 - smoothstep(8.0, 36.0, q.y)));
        color = mix(color, rim.rgb, line(e + 5.0, 0.4) * mix(0.08, 0.38, smoothstep(14.0, 48.0, q.y)));
        // A card passed the glass: a ring that runs over it.
        if (hitTime >= 0.0) {
            float h = length(p - hit);
            float ring = 0.55 * (1.0 - smoothstep(0.0, 16.0, abs(h - hitTime * 150.0)))
                + 0.45 * (1.0 - smoothstep(0.0, 46.0, h)) * exp(-hitTime * 5.0);
            color = mix(color, rim.rgb, exp(-hitTime * 3.6) * ring);
        }
        color = mix(color, rim.rgb, line(d + 0.9, 0.55) * (0.34 + 0.66 * pow(abs(light), 1.6)) * 0.85);
        color = mix(back, color, inside);
    }
    fragColor = vec4(color, 1.0) * qt_Opacity;
}
