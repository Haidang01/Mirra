struct Uniforms {
    aspect: f32,
    is_nv12: f32,
    surface_is_srgb: f32,
    hover_close: f32,
    body_rect: vec4<f32>,    // (x0, y0, x1, y1)
    screen_rect: vec4<f32>,  // (x0, y0, x1, y1)
    flags: vec4<f32>,        // x = premultiplied_alpha, y = glass_frame (0=titanium, 1=glass), z = hover_btn (0=none,1=vol+,2=vol-,3=pwr,4=mute), w = pressed_btn
    extra: vec4<f32>,        // x = orient_mode (0=portrait, 1=landscape_left, 2=landscape_right), y = video_is_landscape (0/1), z = is_limited_range (0=420f full, 1=420v limited), w = LCD stripes (0=off, 1=RGB, -1=BGR)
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

// Precision-machined 3D brushed Titanium side button shader.
// Returns vec4(linear_rgb, coverage_alpha).
fn render_side_button(
    p: vec2<f32>,
    body_edge_x: f32,
    center_y: f32,
    half_h: f32,
    protrude: f32,
    is_left: bool,
    is_mute: bool,
    hovered: bool,
    pressed: bool,
    aa: f32,
) -> vec4<f32> {
    let eff_protrude = select(protrude, max(protrude - 0.0020, 0.0014), pressed);
    // Tuck inner half inside the titanium body rail so the button emerges cleanly from the frame
    let tuck = 0.0042;
    let half_w = (eff_protrude + tuck) * 0.5;
    let cx = select(
        body_edge_x + (eff_protrude - tuck) * 0.5,
        body_edge_x - (eff_protrude - tuck) * 0.5,
        is_left,
    );
    let corner_r = min(0.0023, eff_protrude * 0.58);
    let d = sd_rounded_box(p, vec2<f32>(cx, center_y), vec2<f32>(half_w, half_h), corner_r);
    let mask = 1.0 - smoothstep(-aa, aa, d);
    if (mask <= 0.001) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    // Local coordinates: u_out in [0=frame seam .. 1=outer tip], v_len in [-1=top .. +1=bottom]
    let u_out = select(
        clamp((p.x - body_edge_x) / max(eff_protrude, 0.001), 0.0, 1.0),
        clamp((body_edge_x - p.x) / max(eff_protrude, 0.001), 0.0, 1.0),
        is_left,
    );
    let v_len = clamp((p.y - center_y) / max(half_h, 0.001), -1.0, 1.0);

    // Base brushed Titanium vertical gradient (lit subtly from above)
    var srgb = mix(vec3<f32>(0.37, 0.38, 0.41), vec3<f32>(0.19, 0.20, 0.22), v_len * 0.5 + 0.5);

    // 3D cylindrical horizontal profile: dark contact seam -> polished metallic ridge -> crisp outer edge
    let seam_ao = mix(0.42, 1.0, smoothstep(0.0, 0.28, u_out));
    let t_ridge = (u_out - 0.58) / 0.26;
    let ridge_spec = exp(-(t_ridge * t_ridge)) * 0.22;
    let outer_rim = mix(1.0, 0.68, smoothstep(0.76, 1.0, u_out));

    // Machined top & bottom chamfer specular highlights
    let t_top = (v_len + 0.80) / 0.15;
    let t_bot = (v_len - 0.82) / 0.14;
    let top_chamfer = exp(-(t_top * t_top)) * 0.36 * smoothstep(0.10, 0.65, u_out);
    let bot_chamfer = exp(-(t_bot * t_bot)) * 0.11 * smoothstep(0.15, 0.70, u_out);
    let bot_shadow = mix(1.0, 0.62, smoothstep(0.84, 1.0, v_len));

    srgb = (srgb * seam_ao + vec3<f32>(ridge_spec + top_chamfer + bot_chamfer)) * outer_rim * bot_shadow;

    // Subtle tactile center groove on Mute / Action switch
    if (is_mute) {
        let t_grv = v_len / 0.16;
        let groove = exp(-(t_grv * t_grv)) * 0.20 * smoothstep(0.35, 0.85, u_out);
        srgb = srgb * (1.0 - groove);
    }

    // Refined hover glint & tactile press darkening
    if (hovered) {
        srgb = srgb + vec3<f32>(0.13, 0.14, 0.17);
    }
    if (pressed) {
        srgb = srgb * 0.84;
    }

    return vec4<f32>(to_output_rgb(clamp(srgb, vec3<f32>(0.0), vec3<f32>(1.0))), mask);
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

// Glass around the screen, as straight-alpha sRGB. The desktop shows through it, and it bends the
// edge of the screen into itself the way a rounded pane of glass does.
fn glass_frame(
    p: vec2<f32>,
    aspect: f32,
    d_screen: f32,
    d_body: f32,
    n: vec2<f32>,
    px: f32,
) -> vec4<f32> {
    // 0 at the screen, 1 at the outer edge.
    let across = clamp(d_screen / max(d_screen - d_body, 0.0001), 0.0, 1.0);

    // The further out, the deeper into the screen the glass looks. The samples blur mostly
    // along the edge, or lines of text would show up as stripes.
    let depth = d_screen + mix(0.006, 0.060, across * across);
    let along = vec2<f32>(-n.y, n.x);
    var bent = vec3<f32>(0.0);
    for (var i = -1; i <= 1; i = i + 1) {
        for (var j = -3; j <= 3; j = j + 1) {
            // Shifted per row, so that no two samples lie on the same line of text.
            let at = p - n * (depth + f32(i) * 0.007) + along * (f32(j) + f32(i) / 3.0) * 0.0093;
            let p_uv = vec2<f32>(at.x / aspect, at.y);
            let s = (p_uv - u.screen_rect.xy) / (u.screen_rect.zw - u.screen_rect.xy);
            let uv = video_uv(clamp(s, vec2<f32>(0.0), vec2<f32>(1.0)));
            bent = bent + sample_video_srgb(uv, vec2<f32>(0.0), 0.0);
        }
    }
    bent = bent / 21.0;
    if (u.is_nv12 < 0.5) {
        bent = linear_to_srgb(bent);
    }

    var glass = vec4<f32>(mix(vec3<f32>(0.10, 0.11, 0.14), bent, 0.62), 0.66);

    // Light from the top left of the window, whichever way the phone is turned.
    var light = vec2<f32>(-0.7071, -0.7071);
    if (u.extra.x > 0.5 && u.extra.x < 1.5) {
        light = vec2<f32>(0.7071, -0.7071);
    } else if (u.extra.x >= 1.5) {
        light = vec2<f32>(-0.7071, 0.7071);
    }
    let facing = dot(n, light);
    let lit = max(facing, 0.0) * max(facing, 0.0);
    let back = max(-facing, 0.0) * max(-facing, 0.0);
    let line = max(px * 0.85, 0.0012);
    let white = vec3<f32>(1.0);

    // Body sheen, then a dark seam that keeps the screen's edge crisp, then the bright rim.
    glass = over(glass, vec4<f32>(white, 0.05 + 0.10 * lit * across));
    glass = over(glass, vec4<f32>(vec3<f32>(0.0), 0.55 * bump(d_screen, line * 1.4)));
    glass = over(glass, vec4<f32>(white, (0.05 + 0.22 * back) * bump(d_screen - line * 2.6, line)));
    let rim = 0.26 + 0.62 * lit + 0.34 * back;
    return over(glass, vec4<f32>(white, rim * bump(d_body + line * 1.3, line)));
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
    let s_radius = s_half.x * 0.255;
    let d_screen = sd_rounded_box(p, s_center, s_half, s_radius);

    // Anti-aliasing width (~1.1px)
    let aa = 0.0020;

    // Sample video texture helper coordinates (used only inside screen pixels)
    let screen_uv_raw = (p_uv - u.screen_rect.xy) / (u.screen_rect.zw - u.screen_rect.xy);
    let screen_uv = clamp(screen_uv_raw, vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0));
    let tex_uv = video_uv(screen_uv);
    // One window pixel in `p` units.
    let px = fwidth(p.x);
    var uv_per_px = fwidth(screen_uv_raw);
    if (u.extra.y > 0.5 && orient > 0.5) {
        uv_per_px = uv_per_px.yx;
    }
    // Stripes run along the video's x axis only when the video is as upright as the window.
    let stripes = select(0.0, u.extra.w, (u.extra.y > 0.5) == is_land);

    // Fast-path early exit (~85% of window pixels lie strictly inside the OLED screen):
    // skips 4 side-button SDFs, drop shadow, titanium rim, antenna lines, and speaker slit.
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
    let b_radius = s_radius + (b_half.x - s_half.x);
    let d_body = sd_rounded_box(p, b_center, b_half, b_radius);

    // Precision-machined slim side buttons (real iPhone Pro proportions, ~3.5px protrusion)
    let body_left_x = u.body_rect.x * chassis_aspect;
    let body_right_x = u.body_rect.z * chassis_aspect;

    let hov = u.flags.z;
    let prs = u.flags.w;
    let aa_btn = 0.0014;

    let btn_mute   = render_side_button(p, body_left_x,  0.188, 0.0145, 0.0038, true,  true,  hov > 3.5 && hov < 4.5, prs > 3.5 && prs < 4.5, aa_btn);
    let btn_vol_up = render_side_button(p, body_left_x,  0.258, 0.0315, 0.0044, true,  false, hov > 0.5 && hov < 1.5, prs > 0.5 && prs < 1.5, aa_btn);
    let btn_vol_dn = render_side_button(p, body_left_x,  0.340, 0.0315, 0.0044, true,  false, hov > 1.5 && hov < 2.5, prs > 1.5 && prs < 2.5, aa_btn);
    let btn_power  = render_side_button(p, body_right_x, 0.296, 0.0490, 0.0044, false, false, hov > 2.5 && hov < 3.5, prs > 2.5 && prs < 3.5, aa_btn);

    // 1. Soft drop shadow around phone silhouette
    let shadow_alpha = smoothstep(0.018, 0.0, d_body) * 0.30;
    var out_rgb = vec3<f32>(0.0, 0.0, 0.0);
    var out_a = shadow_alpha;

    let is_glass = u.flags.y > 0.5;
    if (is_glass) {
        let edge = px * 0.75;
        let inside = 1.0 - smoothstep(-edge, edge, d_body);
        let pressed_dim = select(1.0, 0.55, prs > 0.5);
        let btn_mask = max(max(btn_mute.a, btn_vol_up.a), max(btn_vol_dn.a, btn_power.a));
        let is_hot = (hov > 3.5 && btn_mute.a > 0.001)
            || (hov > 0.5 && hov < 1.5 && btn_vol_up.a > 0.001)
            || (hov > 1.5 && hov < 2.5 && btn_vol_dn.a > 0.001)
            || (hov > 2.5 && hov < 3.5 && btn_power.a > 0.001);
        let btn = vec4<f32>(select(vec3<f32>(0.58, 0.61, 0.68), vec3<f32>(0.86, 0.89, 0.95) * pressed_dim, is_hot), btn_mask * 0.78);
        var frame = over(vec4<f32>(0.0, 0.0, 0.0, shadow_alpha * 0.8), btn);
        if (inside > 0.001) {
            let n = rounded_box_normal(p, b_center, b_half, b_radius);
            let glass = glass_frame(p, chassis_aspect, max(d_screen, 0.0), min(d_body, 0.0), n, px);
            // Premultiplied mix, so nothing outside shows under the glass.
            let a = mix(frame.a, glass.a, inside);
            let rgb = mix(frame.rgb * frame.a, glass.rgb * glass.a, inside);
            frame = vec4<f32>(rgb / max(a, 0.0001), a);
        }
        out_rgb = to_output_rgb(frame.rgb);
        out_a = frame.a;
    }

    // 2. Side hardware buttons (drawn behind titanium rail so inner seam tucks cleanly into frame)
    if (!is_glass && btn_mute.a > 0.001) {
        out_rgb = mix(out_rgb, btn_mute.rgb, btn_mute.a);
        out_a = max(out_a, btn_mute.a);
    }
    if (!is_glass && btn_vol_up.a > 0.001) {
        out_rgb = mix(out_rgb, btn_vol_up.rgb, btn_vol_up.a);
        out_a = max(out_a, btn_vol_up.a);
    }
    if (!is_glass && btn_vol_dn.a > 0.001) {
        out_rgb = mix(out_rgb, btn_vol_dn.rgb, btn_vol_dn.a);
        out_a = max(out_a, btn_vol_dn.a);
    }
    if (!is_glass && btn_power.a > 0.001) {
        out_rgb = mix(out_rgb, btn_power.rgb, btn_power.a);
        out_a = max(out_a, btn_power.a);
    }

    // 3. Outer Space-Black Titanium rail + antenna bands + inner black OLED bezel
    let body_mask = 1.0 - smoothstep(-aa, aa, d_body);
    if (!is_glass && body_mask > 0.001) {
        // Metallic titanium band along the outer 0.0090 of the phone body
        let rim_factor = smoothstep(-0.0092, -0.0012, d_body);
        let grad = 0.5 + 0.5 * sin((p_uv.x * 3.0 + p_uv.y * 2.2) * 3.14159);
        var titanium_srgb = mix(vec3<f32>(0.22, 0.23, 0.25), vec3<f32>(0.44, 0.46, 0.50), grad * 0.78);
        // Subtle authentic iPhone Pro antenna resin lines on side rails
        let near_side = step(0.15, abs(p_uv.x - 0.5));
        let t_ant_top = (p_uv.y - 0.095) / 0.0016;
        let t_ant_bot = (p_uv.y - 0.905) / 0.0016;
        let ant_top = exp(-(t_ant_top * t_ant_top));
        let ant_bot = exp(-(t_ant_bot * t_ant_bot));
        let ant_mask = max(ant_top, ant_bot) * near_side * rim_factor;
        titanium_srgb = mix(titanium_srgb, vec3<f32>(0.11, 0.115, 0.125), ant_mask * 0.75);

        // Subtle crisp outer highlight ring
        let highlight = smoothstep(-0.0040, -0.0018, d_body) * (1.0 - smoothstep(-0.0018, 0.0, d_body));
        let bezel_srgb = vec3<f32>(0.026, 0.028, 0.032);
        var chassis_srgb = mix(bezel_srgb, titanium_srgb, rim_factor) + vec3<f32>(highlight * 0.17);

        // Sleek recessed earpiece speaker slit centered in the top bezel
        let spk_y = (u.body_rect.y + u.screen_rect.y) * 0.5 + 0.0010;
        let d_spk = sd_rounded_box(p, vec2<f32>(b_center.x, spk_y), vec2<f32>(0.036, 0.0017), 0.0014);
        let spk_mask = 1.0 - smoothstep(-0.0009, 0.0009, d_spk);
        chassis_srgb = mix(chassis_srgb, vec3<f32>(0.11, 0.12, 0.13), spk_mask * 0.85);

        let chassis_lin = to_output_rgb(chassis_srgb);
        out_rgb = mix(out_rgb, chassis_lin, body_mask);
        out_a = max(out_a, body_mask);
    }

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
