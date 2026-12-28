struct Uniforms {
    aspect: f32,
    is_nv12: f32,
    surface_is_srgb: f32,
    hover_close: f32,
    body_rect: vec4<f32>,    // (x0, y0, x1, y1)
    screen_rect: vec4<f32>,  // (x0, y0, x1, y1)
    flags: vec4<f32>,        // x = premultiplied_alpha, y = unused, z = hover_btn (0=none,1=vol+,2=vol-,3=pwr,4=mute), w = pressed_btn
    extra: vec4<f32>,        // x = orient_mode (0=portrait, 1=landscape_left, 2=landscape_right), y = video_is_landscape (0/1), z = is_limited_range (0=420f full, 1=420v limited), w = LCD stripes (0=off, 1=RGB, -1=BGR)
    metal: vec4<f32>,        // xyz = sRGB color of the frame, w = finish (0=satin, 1=polished, 2=brushed)
    shape: vec4<f32>,        // x = screen corner radius / screen width, y = window length per mm, z = earpiece (0=top edge, 1=notch, 2=above the screen, with a Home button below), w = has a mute switch
    left_top: vec4<f32>,     // start and end of the mute switch or Action button, then of volume up
    left_right: vec4<f32>,   // start and end of volume down, then of the side button
    lines: vec4<f32>,        // start and end of Camera Control (0 = none), then the two antenna lines
    // Only for the phone seen from all sides (turned.wgsl). Places and lengths are in mm.
    turn: vec4<f32>,         // turned to the right and down in radians, z = 0 flat to 1 solid, w = zoom
    glass: vec4<f32>,        // xyz = sRGB color of the back, w = thickness of the phone
    plateau: vec4<f32>,      // center and half the size of the raised part around the cameras
    bump: vec4<f32>,         // x = corner radius and y = height of that part, z = radius and w = height of the lenses
    lens_a: vec4<f32>,       // two lenses
    lens_b: vec4<f32>,       // the third lens, then the flash
    small: vec4<f32>,        // LiDAR scanner, then the microphone
};

@group(0) @binding(0) var t_rgba: texture_2d<f32>;
@group(0) @binding(1) var s_linear: sampler;
@group(0) @binding(2) var<uniform> u: Uniforms;
@group(0) @binding(3) var t_y: texture_2d<f32>;
@group(0) @binding(4) var t_uv: texture_2d<f32>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

fn srgb_to_linear_ch(c: f32) -> f32 {
    if (c <= 0.04045) {
        return c / 12.92;
    }
    return pow((c + 0.055) / 1.055, 2.4);
}

fn to_output_rgb(c: vec3<f32>) -> vec3<f32> {
    if (u.surface_is_srgb > 0.5) {
        return vec3<f32>(
            srgb_to_linear_ch(c.r),
            srgb_to_linear_ch(c.g),
            srgb_to_linear_ch(c.b),
        );
    }
    return c;
}

fn linear_to_srgb_ch(c: f32) -> f32 {
    if (c <= 0.0031308) {
        return c * 12.92;
    }
    return 1.055 * pow(c, 1.0 / 2.4) - 0.055;
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(linear_to_srgb_ch(c.r), linear_to_srgb_ch(c.g), linear_to_srgb_ch(c.b));
}

// Signed distance to an axis-aligned rounded rectangle in aspect-corrected space
fn sd_rounded_box(p: vec2<f32>, center: vec2<f32>, half_size: vec2<f32>, radius: f32) -> f32 {
    let q = abs(p - center) - (half_size - vec2<f32>(radius, radius));
    return length(max(q, vec2<f32>(0.0, 0.0))) + min(max(q.x, q.y), 0.0) - radius;
}

// Outward direction at `p` for the same shape.
fn rounded_box_normal(p: vec2<f32>, center: vec2<f32>, half_size: vec2<f32>, radius: f32) -> vec2<f32> {
    let q = abs(p - center) - (half_size - vec2<f32>(radius, radius));
    var n = vec2<f32>(0.0, 1.0);
    if (q.x > 0.0 && q.y > 0.0) {
        n = normalize(q);
    } else if (q.x > q.y) {
        n = vec2<f32>(1.0, 0.0);
    }
    return n * select(vec2<f32>(1.0), vec2<f32>(-1.0), p < center);
}

// Straight-alpha `src` over straight-alpha `dst`.
fn over(dst: vec4<f32>, src: vec4<f32>) -> vec4<f32> {
    let a = src.a + dst.a * (1.0 - src.a);
    let rgb = src.rgb * src.a + dst.rgb * dst.a * (1.0 - src.a);
    return vec4<f32>(rgb / max(a, 0.0001), a);
}

fn bump(d: f32, width: f32) -> f32 {
    let t = d / width;
    return exp(-t * t);
}

// Light that falls on the frame at a place that faces `n`, from the top left of the window however
// the phone is turned: 1 towards the light, -1 away from it.
fn facing_light(n: vec2<f32>) -> f32 {
    var seen = n;
    if (u.extra.x > 0.5 && u.extra.x < 1.5) {
        seen = vec2<f32>(n.y, -n.x);
    } else if (u.extra.x >= 1.5) {
        seen = vec2<f32>(-n.y, n.x);
    }
    return dot(seen, vec2<f32>(-0.5145, -0.8575));
}

// sRGB color of the metal, seen from the front. `across` runs from 0 at the outer edge to 1 at the
// glass, `along` is the place on the edge in mm.
fn metal_color(n: vec2<f32>, across: f32, along: f32) -> vec3<f32> {
    let facing = facing_light(n);
    let lit = 0.5 + 0.5 * facing;
    // The edge is rounded: its outermost part turns away, the part next to it catches the light.
    let turn = smoothstep(-0.12, 0.30, across);
    var shade = (0.74 + 0.24 * facing) * mix(0.62, 1.0, turn);
    var shine = 0.13 * (0.35 + 0.65 * lit) * bump(across - 0.36, 0.26);
    if (u.metal.w > 1.5) {
        let grain = fract(sin(floor(along * 7.0) * 12.9898) * 43758.5453) - 0.5;
        shade = shade * (1.0 + 0.04 * grain);
        shine = shine * 0.8;
    } else if (u.metal.w > 0.5) {
        // Polished metal mirrors the room: a bright band next to a dark one.
        shade = shade * (0.92 + 0.36 * bump(across - 0.34, 0.20) - 0.30 * bump(across - 0.70, 0.16));
        shine = 0.30 * (0.30 + 0.70 * lit) * bump(across - 0.34, 0.17);
    }
    // Where the metal meets the glass.
    shade = shade * mix(1.0, 0.45, smoothstep(0.80, 1.0, across));
    return clamp(u.metal.rgb * shade + vec3<f32>(shine), vec3<f32>(0.0), vec3<f32>(1.0));
}

// A button on the edge, as straight-alpha sRGB. `edge_x` is where the body ends, `side` is -1.0 on
// the left and 1.0 on the right.
fn side_button(
    p: vec2<f32>,
    edge_x: f32,
    side: f32,
    span: vec2<f32>,
    rise_mm: f32,
    is_hovered: bool,
    is_pressed: bool,
    px: f32,
) -> vec4<f32> {
    let mm = u.shape.y;
    let rise = select(rise_mm, rise_mm * 0.45, is_pressed) * mm;
    let root = 0.6 * mm;
    let half_size = vec2<f32>((rise + root) * 0.5, (span.y - span.x) * 0.5);
    let center = vec2<f32>(edge_x + side * (rise - root) * 0.5, (span.x + span.y) * 0.5);
    let d = sd_rounded_box(p, center, half_size, min(0.35 * mm, half_size.x));
    let mask = 1.0 - smoothstep(-px * 0.75, px * 0.75, d);
    if (mask <= 0.001) {
        return vec4<f32>(0.0);
    }
    // 0 at the tip of the button.
    let across = clamp((edge_x + side * rise - p.x) * side / (1.3 * mm), 0.0, 0.8);
    var color = metal_color(vec2<f32>(side, 0.0), across, p.y / mm);
    // Its ends are rounded as well.
    let to_end = half_size.y - abs(p.y - center.y);
    color = color * mix(0.60, 1.0, smoothstep(0.0, 0.7 * mm, to_end));
    if (is_hovered) {
        color = color + (vec3<f32>(1.0) - color) * 0.28;
    }
    return vec4<f32>(color, mask);
}

// Width of the filter across the LCD stripes, relative to a whole pixel.
const STRIPE_SPAN: f32 = 0.7;

// Cubic filter weight. The strong negative lobe keeps thin text strokes crisp.
fn cubic_weight(d: f32) -> f32 {
    const A: f32 = -0.75;
    let x = abs(d);
    if (x < 1.0) {
        return ((A + 2.0) * x - (A + 3.0)) * x * x + 1.0;
    }
    if (x < 2.0) {
        return (((x - 5.0) * x + 8.0) * x - 4.0) * A;
    }
    return 0.0;
}

// Samples `t` at `uv`, where one window pixel spans `uv_per_px`. A phone window smaller than the
// video uses every video pixel it covers; plain bilinear would skip most and break up small text.
// `stripes` is 1.0 (RGB) or -1.0 (BGR) to sample each channel where its LCD stripe sits, like
// ClearType, and 0.0 to sample all channels at the pixel centre. `luma` spreads a one-channel
// texture over all three channels.
// Explicit LOD 0.0 (one mip level) keeps this legal inside non-uniform branches.
fn sample_scaled(
    t: texture_2d<f32>,
    uv: vec2<f32>,
    uv_per_px: vec2<f32>,
    stripes: f32,
    luma: bool,
) -> vec3<f32> {
    let dims = vec2<f32>(textureDimensions(t));
    let shrink = uv_per_px * dims;
    if (max(shrink.x, shrink.y) <= 1.0) {
        let c = textureSampleLevel(t, s_linear, uv, 0.0);
        return select(c.rgb, c.rrr, luma);
    }
    var span = clamp(shrink, vec2<f32>(1.0), vec2<f32>(8.0));
    let stripe = stripes * span.x / 3.0;
    if (stripes != 0.0) {
        // Three stripes per pixel carry more horizontal detail than one pixel.
        span.x = max(span.x * STRIPE_SPAN, 1.0);
    }
    let center = uv * dims - vec2<f32>(0.5);
    let center_x = vec3<f32>(center.x - stripe, center.x, center.x + stripe);
    let reach = vec2<f32>(2.0 * span.x + abs(stripe), 2.0 * span.y);
    let first = vec2<i32>(ceil(center - reach));
    let last = vec2<i32>(floor(center + reach));
    let edge = vec2<i32>(dims) - vec2<i32>(1);
    var sum = vec3<f32>(0.0);
    var total = vec3<f32>(0.0);
    for (var y = first.y; y <= last.y; y = y + 1) {
        let wy = cubic_weight((f32(y) - center.y) / span.y);
        for (var x = first.x; x <= last.x; x = x + 1) {
            let d = (vec3<f32>(f32(x)) - center_x) / span.x;
            let w = wy * vec3<f32>(cubic_weight(d.r), cubic_weight(d.g), cubic_weight(d.b));
            let c = textureLoad(t, clamp(vec2<i32>(x, y), vec2<i32>(0), edge), 0);
            sum = sum + w * select(c.rgb, c.rrr, luma);
            total = total + w;
        }
    }
    return clamp(sum / total, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn sample_video_srgb(uv: vec2<f32>, uv_per_px: vec2<f32>, stripes: f32) -> vec3<f32> {
    if (u.is_nv12 > 0.5) {
        // One luma value per output channel; they differ only when `stripes` is set.
        var y = sample_scaled(t_y, uv, uv_per_px, stripes, true);
        let uv_val = sample_scaled(t_uv, uv, uv_per_px, 0.0, false).rg;
        // Apple CoreDevice HEVC BT.709: Full-Range (420f: 0..255) vs Limited-Range (420v: 16..235 / 16..240)
        var cb = uv_val.x - 0.5;
        var cr = uv_val.y - 0.5;
        if (u.extra.z > 0.5) {
            y = (y - vec3<f32>(16.0 / 255.0)) * (255.0 / 219.0);
            cb = (uv_val.x - (128.0 / 255.0)) * (255.0 / 224.0);
            cr = (uv_val.y - (128.0 / 255.0)) * (255.0 / 224.0);
        }
        return vec3<f32>(
            clamp(y.r + 1.5748 * cr, 0.0, 1.0),
            clamp(y.g - 0.187324 * cb - 0.468124 * cr, 0.0, 1.0),
            clamp(y.b + 1.8556 * cb, 0.0, 1.0),
        );
    }
    // t_rgba is Rgba8UnormSrgb -> already linear; keep linear path consistent
    return sample_scaled(t_rgba, uv, uv_per_px, stripes, false);
}

// Screen position to video position, for a video that is turned relative to the phone.
fn video_uv(screen_uv: vec2<f32>) -> vec2<f32> {
    let orient = u.extra.x;
    if (u.extra.y > 0.5) {
        if (orient > 0.5 && orient < 1.5) {
            return vec2<f32>(screen_uv.y, 1.0 - screen_uv.x);
        } else if (orient >= 1.5) {
            return vec2<f32>(1.0 - screen_uv.y, screen_uv.x);
        }
    }
    return screen_uv;
}

// The front of the phone around its screen, as straight-alpha sRGB.
fn phone_front(p: vec2<f32>, center: vec2<f32>, half_size: vec2<f32>, radius: f32, px: f32) -> vec4<f32> {
    let mm = u.shape.y;
    let d = sd_rounded_box(p, center, half_size, radius);
    let edge = px * 0.75;
    let mask = 1.0 - smoothstep(-edge, edge, d);
    if (mask <= 0.001) {
        return vec4<f32>(0.0);
    }
    let n = rounded_box_normal(p, center, half_size, radius);
    // At least three pixels, or a small phone would lose its frame.
    let rim = max(1.05 * mm, px * 3.0);
    let from_edge = max(-d, 0.0);

    // Black glass. Its rounded edge catches a little light.
    var color = vec3<f32>(0.012, 0.012, 0.014);
    let glint = bump(from_edge - rim - 0.30 * mm, max(0.16 * mm, px * 0.6));
    color = color + vec3<f32>((0.05 + 0.10 * max(facing_light(n), 0.0)) * glint);

    if (u.shape.z < 0.5) {
        // Earpiece: a slit between the metal and the glass.
        let at = vec2<f32>(center.x, center.y - half_size.y + rim + 0.34 * mm);
        let slit = sd_rounded_box(p, at, vec2<f32>(6.0, 0.27) * mm, 0.27 * mm);
        color = mix(color, vec3<f32>(0.13, 0.13, 0.14), 1.0 - smoothstep(-edge, edge, slit));
    } else if (u.shape.z > 1.5) {
        let ear = vec2<f32>(center.x, (u.body_rect.y + u.screen_rect.y) * 0.5);
        let slit = sd_rounded_box(p, ear, vec2<f32>(4.6, 0.65) * mm, 0.65 * mm);
        color = mix(color, vec3<f32>(0.12, 0.12, 0.13), 1.0 - smoothstep(-edge, edge, slit));
        let home = vec2<f32>(center.x, (u.body_rect.w + u.screen_rect.w) * 0.5);
        let ring = abs(length(p - home) - 5.3 * mm) - 0.22 * mm;
        let lit = 0.24 + 0.10 * facing_light(normalize(p - home + vec2<f32>(0.00001, 0.0)));
        color = mix(color, vec3<f32>(lit), 1.0 - smoothstep(-edge, edge, ring));
    }

    let on_metal = 1.0 - smoothstep(rim - edge, rim + edge, from_edge);
    if (on_metal > 0.001) {
        let along = select(p.y, p.x, abs(n.y) > abs(n.x)) / mm;
        var metal = metal_color(n, clamp(from_edge / rim, 0.0, 1.0), along);
        if (abs(n.x) > 0.99) {
            // Plastic between the parts of the frame, which is an antenna.
            let line = max(0.45 * mm, px * 0.6);
            let antenna = max(bump(p.y - u.lines.z, line), bump(p.y - u.lines.w, line));
            let grey = dot(metal, vec3<f32>(0.30, 0.59, 0.11));
            let plastic = mix(metal, vec3<f32>(grey), 0.5) * select(1.45, 0.70, grey > 0.35);
            metal = mix(metal, plastic, antenna * 0.8);
            // Camera Control does not stand out, it only shows as a darker and smoother part.
            if (u.lines.y > 0.0 && n.x > 0.0) {
                let past = abs(p.y - (u.lines.x + u.lines.y) * 0.5) - (u.lines.y - u.lines.x) * 0.5;
                metal = metal * mix(0.72, 1.0, smoothstep(-edge, edge, past));
                metal = metal * (1.0 - 0.45 * bump(past, max(0.2 * mm, px * 0.6)));
            }
        }
        color = mix(color, metal, on_metal);
    }
    return vec4<f32>(color, mask);
}

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
    var positions = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0,  1.0),
    );
    var uvs = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 0.0),
    );

    let p = positions[idx];
    var out: VsOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = uvs[idx];
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let orient = u.extra.x;
    let is_land = orient > 0.5;
    let chassis_aspect = select(u.aspect, 1.0 / max(u.aspect, 0.01), is_land);

    // Map window UV into canonical portrait chassis UV (0..1) so body, bezel, buttons,
    // antenna lines, and earpiece slit all rotate seamlessly 90 degrees with the phone.
    var p_uv = in.uv;
    if (orient > 0.5 && orient < 1.5) {
        // LandscapeLeft: Dynamic Island on left edge, Volume buttons on bottom, Power on top
        p_uv = vec2<f32>(1.0 - in.uv.y, in.uv.x);
    } else if (orient >= 1.5) {
        // LandscapeRight: Dynamic Island on right edge, Volume buttons on top, Power on bottom
        p_uv = vec2<f32>(in.uv.y, 1.0 - in.uv.x);
    }

    let p = vec2<f32>(p_uv.x * chassis_aspect, p_uv.y);

    // Inner OLED screen geometry (Apple concentric corner radii: body_r = screen_r + bezel)
    let s_center = vec2<f32>(
        (u.screen_rect.x + u.screen_rect.z) * 0.5 * chassis_aspect,
        (u.screen_rect.y + u.screen_rect.w) * 0.5,
    );
    let s_half = vec2<f32>(
        (u.screen_rect.z - u.screen_rect.x) * 0.5 * chassis_aspect,
        (u.screen_rect.w - u.screen_rect.y) * 0.5,
    );
    let s_radius = s_half.x * 2.0 * u.shape.x;
    let d_screen = sd_rounded_box(p, s_center, s_half, s_radius);

    // Sample video texture helper coordinates (used only inside screen pixels)
    let screen_uv_raw = (p_uv - u.screen_rect.xy) / (u.screen_rect.zw - u.screen_rect.xy);
    let screen_uv = clamp(screen_uv_raw, vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0));
    let tex_uv = video_uv(screen_uv);
    // One window pixel in `p` units.
    let px = fwidth(p.x);
    // Half the width of a smooth edge.
    let aa = px * 0.75;
    var uv_per_px = fwidth(screen_uv_raw);
    if (u.extra.y > 0.5 && orient > 0.5) {
        uv_per_px = uv_per_px.yx;
    }
    // Stripes run along the video's x axis only when the video is as upright as the window.
    let stripes = select(0.0, u.extra.w, (u.extra.y > 0.5) == is_land);

    // Fast-path early exit (~85% of window pixels lie strictly inside the OLED screen):
    // skips 4 side-button SDFs, drop shadow, metal rim, antenna lines, and speaker slit.
    // Even when hovering the close badge (`hover_close > 0.01`), only the tiny top-right
    // corner bounding box needs the full shader pass!
    let in_close_badge_box = u.hover_close > 0.01
        && p.x > (u.screen_rect.z * chassis_aspect - 0.14)
        && p.y < (u.screen_rect.y + 0.14);
    if (d_screen < -aa && !in_close_badge_box) {
        let video_col_raw = sample_video_srgb(tex_uv, uv_per_px, stripes);
        let video_lin = select(video_col_raw, to_output_rgb(video_col_raw), u.is_nv12 > 0.5);
        return vec4<f32>(video_lin, 1.0);
    }

    // Body geometry in aspect-corrected space (concentric with OLED screen)
    let b_center = vec2<f32>(
        (u.body_rect.x + u.body_rect.z) * 0.5 * chassis_aspect,
        (u.body_rect.y + u.body_rect.w) * 0.5,
    );
    let b_half = vec2<f32>(
        (u.body_rect.z - u.body_rect.x) * 0.5 * chassis_aspect,
        (u.body_rect.w - u.body_rect.y) * 0.5,
    );
    // The edges run parallel to each other, except where the screen has square corners.
    let b_radius = select(s_radius + (b_half.x - s_half.x), 10.0 * u.shape.y, s_radius <= 0.0);
    let d_body = sd_rounded_box(p, b_center, b_half, b_radius);

    let left_x = u.body_rect.x * chassis_aspect;
    let right_x = u.body_rect.z * chassis_aspect;
    let hov = u.flags.z;
    let prs = u.flags.w;
    let mute_rise = select(0.62, 0.50, u.shape.w > 0.5);

    // 1. Soft shadow, darker close to the phone. It ends before the window does.
    let away = clamp(d_body / (2.5 * u.shape.y), 0.0, 1.0);
    var frame = vec4<f32>(0.0, 0.0, 0.0, 0.34 * (1.0 - away) * (1.0 - away));

    // 2. Buttons, which come out from under the metal
    frame = over(frame, side_button(p, left_x, -1.0, u.left_top.xy, mute_rise, hov > 3.5, prs > 3.5, px));
    frame = over(frame, side_button(p, left_x, -1.0, u.left_top.zw, 0.62, hov > 0.5 && hov < 1.5, prs > 0.5 && prs < 1.5, px));
    frame = over(frame, side_button(p, left_x, -1.0, u.left_right.xy, 0.62, hov > 1.5 && hov < 2.5, prs > 1.5 && prs < 2.5, px));
    frame = over(frame, side_button(p, right_x, 1.0, u.left_right.zw, 0.62, hov > 2.5 && hov < 3.5, prs > 2.5 && prs < 3.5, px));

    // 3. Metal and black glass
    frame = over(frame, phone_front(p, b_center, b_half, b_radius, px));
    var out_rgb = to_output_rgb(frame.rgb);
    var out_a = frame.a;

    // 4. Inner OLED screen (anti-aliased rounded cutout; sample video only for screen pixels)
    let screen_mask = 1.0 - smoothstep(-aa, aa, d_screen);
    if (screen_mask > 0.001) {
        let video_col_raw = sample_video_srgb(tex_uv, uv_per_px, stripes);
        let video_lin = select(video_col_raw, to_output_rgb(video_col_raw), u.is_nv12 > 0.5);
        out_rgb = mix(out_rgb, video_lin, screen_mask);
        out_a = max(out_a, screen_mask);
    }

    // 5. Clean hover-only floating close badge (always at window top-right corner)
    if (u.hover_close > 0.01) {
        let p_close = select(
            vec2<f32>(in.uv.x * u.aspect, in.uv.y),
            vec2<f32>(in.uv.x, in.uv.y * chassis_aspect),
            is_land,
        );
        let close_c = select(
            vec2<f32>(0.942 * u.aspect, 0.028),
            vec2<f32>(0.972, 0.058 * chassis_aspect),
            is_land,
        );
        let d_close = length(p_close - close_c) - 0.0145;
        let close_bg = (1.0 - smoothstep(-aa, aa, d_close)) * u.hover_close * 0.94;
        if (close_bg > 0.001) {
            let pill_srgb = vec3<f32>(0.90, 0.25, 0.23);
            let cp = p_close - close_c;
            let x1 = abs(cp.x - cp.y) * 0.7071;
            let x2 = abs(cp.x + cp.y) * 0.7071;
            let x_box = max(abs(cp.x), abs(cp.y)) - 0.0056;
            let d_cross = max(min(x1, x2) - 0.0015, x_box);
            let cross_mask = 1.0 - smoothstep(-0.0009, 0.0009, d_cross);
            let close_col = mix(to_output_rgb(pill_srgb), to_output_rgb(vec3<f32>(1.0, 1.0, 1.0)), cross_mask);
            out_rgb = mix(out_rgb, close_col, close_bg);
            out_a = max(out_a, close_bg);
        }
    }

    // Premultiply RGB by alpha when swapchain uses PreMultiplied compositing
    if (u.flags.x > 0.5) {
        if (u.surface_is_srgb > 0.5) {
            // Windows blends the encoded values, so the alpha has to be applied to those.
            out_rgb = to_output_rgb(linear_to_srgb(out_rgb) * out_a);
        } else {
            out_rgb = out_rgb * out_a;
        }
    }

    return vec4<f32>(out_rgb, out_a);
}
