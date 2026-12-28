// The phone as a solid, for looking at it from all sides. Goes after chassis.wgsl.
//
// Lengths are in millimeters. The phone lies around the origin: x to its right and y down as seen
// from the front, z towards the user. Rays are followed through its distance function, which needs
// no meshes, no depth buffer and no textures besides the picture.

// From the eye to the glass.
const EYE: f32 = 520.0;
// Rounding between the front and the sides.
const EDGE: f32 = 0.9;
const STEPS: i32 = 72;
const HIT: f32 = 0.015;

struct Hit {
    at: vec3<f32>,
    // How close the ray came, in pixels; 0 when it hit.
    miss: f32,
};

struct Seen {
    color: vec4<f32>,
    // Far from any edge.
    is_plain: bool,
};

fn mm_per_unit() -> f32 {
    return 1.0 / u.shape.y;
}

fn body_center() -> vec2<f32> {
    let aspect = select(u.aspect, 1.0 / max(u.aspect, 0.01), u.extra.x > 0.5);
    return vec2<f32>((u.body_rect.x + u.body_rect.z) * 0.5 * aspect, (u.body_rect.y + u.body_rect.w) * 0.5);
}

fn body_half() -> vec2<f32> {
    let aspect = select(u.aspect, 1.0 / max(u.aspect, 0.01), u.extra.x > 0.5);
    let size = vec2<f32>((u.body_rect.z - u.body_rect.x) * aspect, u.body_rect.w - u.body_rect.y);
    return size * 0.5 * mm_per_unit();
}

fn screen_half() -> vec2<f32> {
    let aspect = select(u.aspect, 1.0 / max(u.aspect, 0.01), u.extra.x > 0.5);
    let size = vec2<f32>((u.screen_rect.z - u.screen_rect.x) * aspect, u.screen_rect.w - u.screen_rect.y);
    return size * 0.5 * mm_per_unit();
}

fn body_radius() -> f32 {
    let screen = screen_half().x;
    return screen * 2.0 * u.shape.x + body_half().x - screen;
}

// A direction in the window to one on the phone.
fn to_phone(v: vec3<f32>) -> vec3<f32> {
    let s = sin(u.turn.xy);
    let c = cos(u.turn.xy);
    let a = vec3<f32>(v.x, v.y * c.y - v.z * s.y, v.y * s.y + v.z * c.y);
    let b = vec3<f32>(a.x * c.x - a.z * s.x, a.y, a.x * s.x + a.z * c.x);
    if (u.extra.x > 1.5) {
        return vec3<f32>(b.y, -b.x, b.z);
    } else if (u.extra.x > 0.5) {
        return vec3<f32>(-b.y, b.x, b.z);
    }
    return b;
}

fn to_window(p: vec3<f32>) -> vec3<f32> {
    let s = sin(u.turn.xy);
    let c = cos(u.turn.xy);
    var b = p;
    if (u.extra.x > 1.5) {
        b = vec3<f32>(-p.y, p.x, p.z);
    } else if (u.extra.x > 0.5) {
        b = vec3<f32>(p.y, -p.x, p.z);
    }
    let a = vec3<f32>(b.x * c.x + b.z * s.x, b.y, b.z * c.x - b.x * s.x);
    return vec3<f32>(a.x, a.y * c.y + a.z * s.y, a.z * c.y - a.y * s.y);
}

// A flat shape with the distance `d` around its outline, made `half` thick to both sides.
fn thick(d: f32, z: f32, half: f32, r: f32) -> f32 {
    let w = vec2<f32>(d + r, abs(z) - half + r);
    return min(max(w.x, w.y), 0.0) + length(max(w, vec2<f32>(0.0))) - r;
}

// Start and end of a button in the window to those on the phone.
fn span_mm(span: vec2<f32>) -> vec2<f32> {
    return (span - vec2<f32>(body_center().y)) * mm_per_unit();
}

const BUTTON_HALF_WIDTH: f32 = 1.45;

fn button(p: vec3<f32>, side: f32, span: vec2<f32>, rise: f32) -> f32 {
    let at = span_mm(span);
    let q = vec2<f32>(p.y - (at.x + at.y) * 0.5, p.z);
    let half_size = vec2<f32>((at.y - at.x) * 0.5, BUTTON_HALF_WIDTH);
    let d = sd_rounded_box(q, vec2<f32>(0.0), half_size, BUTTON_HALF_WIDTH);
    return thick(d, p.x - side * body_half().x, rise, 0.25);
}

fn outline(p: vec2<f32>) -> f32 {
    return sd_rounded_box(p, vec2<f32>(0.0), body_half(), body_radius());
}

fn lens_outline(p: vec2<f32>) -> f32 {
    return min(min(length(p - u.lens_a.xy), length(p - u.lens_a.zw)), length(p - u.lens_b.xy)) - u.bump.z;
}

fn plateau_outline(p: vec2<f32>) -> f32 {
    return sd_rounded_box(p, u.plateau.xy, u.plateau.zw, u.bump.x);
}

fn phone_distance(p: vec3<f32>) -> f32 {
    let half = u.glass.w * 0.5;
    var d = thick(outline(p.xy), p.z, half, EDGE);
    // Nothing stands out further than the lenses.
    if (d > u.bump.w + 3.0) {
        return d - u.bump.w - 1.0;
    }
    if (p.x < 0.0) {
        d = min(d, button(p, -1.0, u.left_top.xy, 0.50));
        d = min(d, button(p, -1.0, u.left_top.zw, 0.62));
        d = min(d, button(p, -1.0, u.left_right.xy, 0.62));
    } else {
        d = min(d, button(p, 1.0, u.left_right.zw, 0.62));
    }
    if (p.z < 0.0) {
        d = min(d, thick(plateau_outline(p.xy), p.z + half, u.bump.y, 0.8));
        d = min(d, thick(lens_outline(p.xy), p.z + half, u.bump.w, 0.35));
    }
    return d;
}

fn normal_at(p: vec3<f32>) -> vec3<f32> {
    let e = vec2<f32>(0.03, -0.03);
    return normalize(
        e.xyy * phone_distance(p + e.xyy)
        + e.yyx * phone_distance(p + e.yyx)
        + e.yxy * phone_distance(p + e.yxy)
        + e.xxx * phone_distance(p + e.xxx),
    );
}

// `px_mm` is the size of a window pixel at the glass.
fn follow(start: vec3<f32>, dir: vec3<f32>, px_mm: f32) -> Hit {
    // The box around the phone, with room for soft edges.
    let room = 3.0 * px_mm + 0.7;
    let half = u.glass.w * 0.5;
    let high = vec3<f32>(body_half() + vec2<f32>(room), half + room);
    let low = vec3<f32>(-high.xy, -half - u.bump.w - room);
    let inverse = 1.0 / select(dir, vec3<f32>(0.00001), abs(dir) < vec3<f32>(0.00001));
    let a = (low - start) * inverse;
    let b = (high - start) * inverse;
    let near = min(a, b);
    let far = max(a, b);
    var t = max(max(near.x, near.y), near.z);
    let end = min(min(far.x, far.y), far.z);
    var hit = Hit(vec3<f32>(0.0), 1000.0);
    if (t >= end) {
        return hit;
    }
    for (var i = 0; i < STEPS; i = i + 1) {
        let p = start + dir * t;
        let d = phone_distance(p);
        let miss = d / px_mm;
        if (miss < hit.miss) {
            hit = Hit(p, miss);
        }
        if (d < HIT) {
            hit.miss = 0.0;
            break;
        }
        t = t + d;
        if (t > end) {
            break;
        }
    }
    return hit;
}

// Brightness of the room in a direction in the window: a wide light above, one tall light on each
// side, a dark floor.
fn room_light(r: vec3<f32>) -> f32 {
    let above = 0.55 * smoothstep(-0.15, 0.95, -r.y);
    let left = 0.75 * bump(r.x + 0.58, 0.22) * smoothstep(-0.95, 0.2, -r.y);
    let right = 0.40 * bump(r.x - 0.78, 0.16) * smoothstep(-0.95, 0.2, -r.y);
    let behind_user = 0.34 * smoothstep(0.1, 1.0, r.z);
    return 0.12 + above + left + right + behind_user;
}

fn metal_solid(n: vec3<f32>, r: vec3<f32>, along: f32) -> vec3<f32> {
    var light = room_light(r);
    if (u.metal.w < 0.5 || u.metal.w > 1.5) {
        // Matte metal shows no clear reflections.
        light = 0.30 + 0.42 * max(dot(n, vec3<f32>(-0.42, -0.62, 0.66)), 0.0) + 0.25 * light;
    }
    if (u.metal.w > 1.5) {
        light = light * (1.0 + 0.04 * (fract(sin(floor(along * 7.0) * 12.9898) * 43758.5453) - 0.5));
    }
    return clamp(u.metal.rgb * (0.30 + 1.02 * light) + vec3<f32>(0.16 * light * light), vec3<f32>(0.0), vec3<f32>(1.0));
}

// 1 inside, 0 outside.
fn inside(d: f32, soft: f32) -> f32 {
    return 1.0 - smoothstep(-soft, soft, d);
}

// The metal between front and back: its antenna lines, what is around the buttons, and the holes at
// the bottom.
fn side_details(color: vec3<f32>, p: vec3<f32>, n: vec3<f32>, soft: f32) -> vec3<f32> {
    let half = body_half();
    var c = color;
    var line = 1000.0;
    if (abs(n.x) > abs(n.y)) {
        let lines = span_mm(u.lines.zw);
        line = min(abs(p.y - lines.x), abs(p.y - lines.y));
    } else {
        // Its place on the short sides mirrors the one on the long sides.
        let from_corner = span_mm(u.lines.zz).x + half.y;
        line = abs(p.x - (half.x - from_corner) * select(-1.0, 1.0, p.y < 0.0));
    }
    let grey = dot(c, vec3<f32>(0.30, 0.59, 0.11));
    let plastic = mix(c, vec3<f32>(grey), 0.5) * select(1.45, 0.70, grey > 0.35);
    c = mix(c, plastic, inside(line - 0.45, soft) * 0.8);

    if (abs(n.x) > 0.8 && abs(p.x) < half.x + 0.05) {
        var gap = 1000.0;
        if (p.x < 0.0) {
            for (var i = 0; i < 3; i = i + 1) {
                var span = u.left_top.xy;
                if (i == 1) {
                    span = u.left_top.zw;
                } else if (i == 2) {
                    span = u.left_right.xy;
                }
                let at = span_mm(span);
                let q = vec2<f32>(p.y - (at.x + at.y) * 0.5, p.z);
                gap = min(gap, sd_rounded_box(q, vec2<f32>(0.0), vec2<f32>((at.y - at.x) * 0.5, BUTTON_HALF_WIDTH), BUTTON_HALF_WIDTH));
            }
            // The SIM tray, a little below the buttons.
            let tray = vec2<f32>(p.y - (span_mm(u.left_right.xy).y + 19.0), p.z);
            let rim = abs(sd_rounded_box(tray, vec2<f32>(0.0), vec2<f32>(7.4, 1.35), 1.35)) - 0.07;
            let pin = length(tray - vec2<f32>(5.6, 0.0)) - 0.45;
            c = c * (1.0 - 0.75 * inside(min(rim, pin), soft));
        } else {
            let at = span_mm(u.left_right.zw);
            let q = vec2<f32>(p.y - (at.x + at.y) * 0.5, p.z);
            gap = sd_rounded_box(q, vec2<f32>(0.0), vec2<f32>((at.y - at.x) * 0.5, BUTTON_HALF_WIDTH), BUTTON_HALF_WIDTH);
        }
        c = c * mix(0.30, 1.0, smoothstep(0.05, 0.32 + soft, gap));
    }
    if (n.y > 0.8) {
        let port = sd_rounded_box(p.xz, vec2<f32>(0.0), vec2<f32>(4.45, 1.45), 1.45);
        c = c * mix(1.0, 1.25, inside(port - 0.35, soft));
        c = mix(c, vec3<f32>(0.02), inside(port, soft));
        // Its contacts, deep inside.
        let tongue = sd_rounded_box(p.xz, vec2<f32>(0.0, -0.55), vec2<f32>(3.4, 0.28), 0.1);
        c = mix(c, vec3<f32>(0.10, 0.09, 0.07), inside(tongue, soft));
        let screw = length(vec2<f32>(abs(p.x) - 7.6, p.z)) - 0.85;
        c = mix(c, color * 0.55, inside(screw, soft));
        c = mix(c, vec3<f32>(0.05), inside(screw + 0.45, soft));
        let first = 10.9;
        let step = 2.45;
        let count = select(5.0, 7.0, p.x > 0.0);
        let index = clamp(round((abs(p.x) - first) / step), 0.0, count - 1.0);
        let hole = length(vec2<f32>(abs(p.x) - first - index * step, p.z)) - 0.72;
        c = mix(c, vec3<f32>(0.015), inside(hole, soft));
    }
    return c;
}

fn lens(p: vec2<f32>, dir: vec3<f32>, r: vec3<f32>, soft: f32) -> vec3<f32> {
    var center = u.lens_a.xy;
    if (length(p - u.lens_a.zw) < length(p - center)) {
        center = u.lens_a.zw;
    }
    if (length(p - u.lens_b.xy) < length(p - center)) {
        center = u.lens_b.xy;
    }
    let q = p - center;
    // What lies `depth` below the glass moves against it when the phone turns.
    let slope = dir.xy / max(dir.z, 0.35);
    let deep = length(q + slope * 1.6);
    let deeper = length(q + slope * 3.2);
    let size = u.bump.z * 0.83;
    var c = vec3<f32>(0.018, 0.018, 0.022);
    c = c + vec3<f32>(0.060) * bump(deep - size * 0.86, 0.22 + soft);
    c = c + vec3<f32>(0.045) * bump(deep - size * 0.66, 0.16 + soft);
    c = mix(c, vec3<f32>(0.030, 0.034, 0.055), inside(deeper - size * 0.50, 0.12 + soft));
    c = mix(c, vec3<f32>(0.004), inside(deeper - size * 0.24, 0.10 + soft));
    // The coating throws back blue and violet.
    let glow = length(q + slope * 3.2 - vec2<f32>(0.9, -1.3)) / size;
    c = c + vec3<f32>(0.07, 0.10, 0.26) * bump(glow, 0.30);
    c = c + vec3<f32>(0.16, 0.06, 0.17) * bump(length(q + slope * 3.2 + vec2<f32>(1.2, -1.5)) / size, 0.17);
    return c + vec3<f32>(0.05 + 0.12 * pow(1.0 - max(dir.z, 0.0), 3.0)) * room_light(r);
}

// Color of the back at `p`, where the ray `dir` meets it.
fn back(p: vec3<f32>, dir: vec3<f32>, n: vec3<f32>, r: vec3<f32>, soft: f32) -> vec3<f32> {
    let half = u.glass.w * 0.5;
    let light = max(dot(n, vec3<f32>(-0.42, -0.62, 0.66)), 0.0);
    let edge_on = pow(1.0 - clamp(n.z, 0.0, 1.0), 4.0);
    let seen = room_light(r);
    // Frosted glass.
    var c = u.glass.rgb * (0.74 + 0.27 * light) + vec3<f32>(0.035 * seen + 0.10 * edge_on);
    let on_plateau = plateau_outline(p.xy);
    if (p.z > -half - 0.05) {
        // The plateau keeps some light away.
        return c * mix(0.72, 1.0, smoothstep(0.0, 1.6, on_plateau));
    }
    c = u.glass.rgb * (0.66 + 0.24 * light) + vec3<f32>(0.09 * seen + 0.20 * edge_on);
    let on_lens = lens_outline(p.xy);
    if (p.z < -half - u.bump.y - 0.05) {
        let metal = metal_solid(n, r, 0.0);
        if (dot(to_phone(n), vec3<f32>(0.0, 0.0, -1.0)) < 0.8) {
            return metal * 0.85;
        }
        return mix(metal, lens(p.xy, dir, r, soft), inside(on_lens + u.bump.z * 0.17, soft));
    }
    c = c * mix(0.55, 1.0, smoothstep(0.0, 0.9, on_lens));
    let flash = length(p.xy - u.lens_b.zw);
    if (flash < 4.5) {
        var lamp = vec3<f32>(0.93, 0.90, 0.80) * (0.72 + 0.35 * light);
        lamp = mix(lamp, vec3<f32>(0.96, 0.84, 0.48), 0.75 * inside(flash - 1.5, 0.5 + soft));
        lamp = lamp * (1.0 - 0.18 * bump(flash - 2.1, 0.25 + soft));
        c = mix(c, vec3<f32>(0.10), inside(flash - 3.45, soft));
        c = mix(c, lamp, inside(flash - 3.05, soft));
    }
    let lidar = length(p.xy - u.small.xy) - 3.1;
    c = mix(c, vec3<f32>(0.022, 0.020, 0.026) + vec3<f32>(0.06 * seen), inside(lidar, soft));
    c = mix(c, vec3<f32>(0.02), inside(length(p.xy - u.small.zw) - 0.62, soft));
    return c;
}

// The phone where the ray meets it, as straight-alpha sRGB.
fn look(start: vec3<f32>, dir: vec3<f32>, px: f32, px_mm: f32, uv_per_px: vec2<f32>) -> Seen {
    let hit = follow(start, dir, px_mm);
    let cover = clamp(1.0 - hit.miss, 0.0, 1.0);
    if (cover <= 0.0) {
        return Seen(vec4<f32>(0.0), false);
    }
    let front = u.glass.w * 0.5;
    let screen_mm = screen_half();
    let p = hit.at;
    let n = normal_at(p);
    let n_window = to_window(n);
    let ray = to_window(dir);
    let r = reflect(ray, n_window);
    // A pixel covers more of a surface that is seen at an angle.
    let soft = px_mm * 0.75 / clamp(abs(dot(n, dir)), 0.25, 1.0);
    let from_edge = -outline(p.xy);
    let along = select(p.y, p.x, abs(n.y) > abs(n.x));
    let metal = side_details(metal_solid(n_window, r, along), p, n, soft);
    var c = metal;
    if (n.z > 0.02 && p.z > front - EDGE - 0.02) {
        // The same drawing as the upright phone, so that nothing jumps when it starts to turn.
        let flat_p = p.xy * u.shape.y + body_center();
        let drawn = phone_front(flat_p, body_center(), body_half() * u.shape.y, body_radius() * u.shape.y, px).rgb;
        let rim = max(1.05, px_mm * 3.0);
        let on_metal = inside(from_edge - rim, soft);
        let edge_on = pow(1.0 - clamp(n_window.z, 0.0, 1.0), 5.0);
        let glare = u.turn.z * (0.02 + 0.45 * edge_on) * room_light(r);
        c = drawn;
        let on_screen = inside(sd_rounded_box(p.xy, vec2<f32>(0.0), screen_mm, screen_mm.x * 2.0 * u.shape.x), soft);
        if (on_screen > 0.001) {
            let uv = clamp((p.xy + screen_mm) / (2.0 * screen_mm), vec2<f32>(0.0), vec2<f32>(1.0));
            let raw = sample_video_srgb(video_uv(uv), uv_per_px, 0.0);
            let picture = select(linear_to_srgb(raw), raw, u.is_nv12 > 0.5);
            c = mix(c, picture, on_screen);
        }
        c = c + vec3<f32>(glare);
        c = mix(c, mix(drawn, metal, u.turn.z), on_metal);
    } else if (n.z < -0.02 && p.z < -front + EDGE + 0.02 && abs(p.x) < body_half().x - 0.02) {
        c = back(p, dir, n_window, r, soft);
        if (p.z > -front - 0.05) {
            c = mix(c, metal, inside(from_edge - 1.05, soft));
        }
    } else if (p.z < -front - 0.02) {
        c = back(p, dir, n_window, r, soft);
    }
    let is_plain = hit.miss == 0.0 && from_edge > 2.8 && (n.z > 0.99 || (n.z < -0.99 && plateau_outline(p.xy) > 2.5));
    return Seen(vec4<f32>(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)), cover), is_plain);
}

@fragment
fn fs_turned(in: VsOut) -> @location(0) vec4<f32> {
    let is_land = u.extra.x > 0.5;
    let chassis_aspect = select(u.aspect, 1.0 / max(u.aspect, 0.01), is_land);
    // Window lengths, where the long side is 1.
    let size = select(vec2<f32>(chassis_aspect, 1.0), vec2<f32>(1.0, chassis_aspect), is_land);
    let w = (in.uv - vec2<f32>(0.5)) * size;
    let px = abs(dpdx(w.x));
    let px_mm = px * mm_per_unit() / u.turn.w;

    let front = u.glass.w * 0.5;
    let eye = vec3<f32>(0.0, 0.0, front + EYE);
    let start = to_phone(eye);
    let dir = to_phone(normalize(vec3<f32>(w * mm_per_unit() / u.turn.w, front) - eye));

    // Where the ray meets the plane of the glass, for the size of a pixel on the picture. It has to
    // be known everywhere, not only where the glass is hit.
    let screen_mm = screen_half();
    let to_glass = (front - start.z) / select(dir.z, -0.00001, abs(dir.z) < 0.00001);
    let on_glass = (start + dir * to_glass).xy;
    let glass_uv = (on_glass + screen_mm) / (2.0 * screen_mm);
    // More detail than this cannot be seen on a surface that is this steep.
    let widest = vec2<f32>(4.0) / vec2<f32>(max(textureDimensions(t_y), textureDimensions(t_rgba)));
    var uv_per_px = fwidth(glass_uv);
    if (u.extra.y > 0.5 && is_land) {
        uv_per_px = uv_per_px.yx;
    }
    uv_per_px = min(uv_per_px, widest);

    // The soft shadow of the upright phone goes away as it turns.
    let upright = select(w, vec2<f32>(-w.y, w.x), is_land) * mm_per_unit();
    let away = clamp(outline(upright) / 2.5, 0.0, 1.0);
    var color = vec4<f32>(0.0, 0.0, 0.0, 0.34 * (1.0 - away) * (1.0 - away) * (1.0 - u.turn.z));

    var seen = look(start, dir, px, px_mm, uv_per_px);
    if (!seen.is_plain && seen.color.a > 0.0) {
        // Edges need more than one ray per pixel.
        var spots = array<vec2<f32>, 4>(
            vec2<f32>(-0.125, -0.375),
            vec2<f32>(0.375, -0.125),
            vec2<f32>(0.125, 0.375),
            vec2<f32>(-0.375, 0.125),
        );
        var sum = vec4<f32>(0.0);
        for (var i = 0; i < 4; i = i + 1) {
            let at = (w + spots[i] * px) * mm_per_unit() / u.turn.w;
            let one = look(start, to_phone(normalize(vec3<f32>(at, front) - eye)), px, px_mm, uv_per_px).color;
            sum = sum + vec4<f32>(one.rgb * one.a, one.a);
        }
        seen.color = vec4<f32>(sum.rgb / max(sum.a, 0.0001), sum.a * 0.25);
    }
    color = over(color, seen.color);

    var rgb = to_output_rgb(color.rgb);
    if (u.flags.x > 0.5) {
        if (u.surface_is_srgb > 0.5) {
            rgb = to_output_rgb(color.rgb * color.a);
        } else {
            rgb = rgb * color.a;
        }
    }
    return vec4<f32>(rgb, color.a);
}
