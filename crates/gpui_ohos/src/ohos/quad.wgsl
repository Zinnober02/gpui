// Rounded-rectangle shader: fill, border and alpha, antialiased.
//
// The fill comes from the quad's own Background bytes (solid colour, linear gradient,
// slash pattern or checkerboard), decoded and evaluated per pixel the same way as
// gpui_wgpu's shaders.wgsl. Local coordinates and half extents are in device pixels
// relative to the quad centre; the signed distance field drives both the outer
// antialiasing and the border band.

const M_PI_F: f32 = 3.1415926;

struct VertexIn {
    @location(0) position: vec2<f32>,
    @location(1) local: vec2<f32>,
    @location(2) half_size: vec2<f32>,
    @location(3) radii: vec4<f32>,
    @location(4) border: vec2<f32>,
    @location(5) border_color: vec4<f32>,
    @location(6) center: vec2<f32>,
    @location(7) background_words0: vec4<u32>,
    @location(8) background_words1: vec4<u32>,
    @location(9) background_words2: vec4<u32>,
    @location(10) background_words3: vec4<u32>,
    @location(11) background_words4: vec4<u32>,
};

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) half_size: vec2<f32>,
    @location(2) radii: vec4<f32>,
    @location(3) border: vec2<f32>,
    @location(4) border_color: vec4<f32>,
    @location(5) @interpolate(flat) center: vec2<f32>,
    @location(6) @interpolate(flat) background_words0: vec4<u32>,
    @location(7) @interpolate(flat) background_words1: vec4<u32>,
    @location(8) @interpolate(flat) background_words2: vec4<u32>,
    @location(9) @interpolate(flat) background_words3: vec4<u32>,
    @location(10) @interpolate(flat) background_words4: vec4<u32>,
};

@vertex
fn vs_main(input: VertexIn) -> VertexOut {
    var output: VertexOut;
    output.position = vec4<f32>(input.position, 0.0, 1.0);
    output.local = input.local;
    output.half_size = input.half_size;
    output.radii = input.radii;
    output.border = input.border;
    output.border_color = input.border_color;
    output.center = input.center;
    output.background_words0 = input.background_words0;
    output.background_words1 = input.background_words1;
    output.background_words2 = input.background_words2;
    output.background_words3 = input.background_words3;
    output.background_words4 = input.background_words4;
    return output;
}

// The layout of gpui's repr(C) Background, as shaders.wgsl declares it.
struct Hsla {
    h: f32,
    s: f32,
    l: f32,
    a: f32,
}

struct LinearColorStop {
    color: Hsla,
    percentage: f32,
}

struct Background {
    tag: u32,
    color_space: u32,
    solid: Hsla,
    gradient_angle_or_pattern_height: f32,
    colors: array<LinearColorStop, 2>,
    pad: u32,
}

struct PreparedBackground {
    color0: vec4<f32>,
    color1: vec4<f32>,
    tag: u32,
}

fn build_background(w0: vec4<u32>, w1: vec4<u32>, w2: vec4<u32>, w3: vec4<u32>, w4: vec4<u32>) -> Background {
    var background: Background;
    background.tag = w0.x;
    background.color_space = w0.y;
    background.solid = Hsla(bitcast<f32>(w0.z), bitcast<f32>(w0.w), bitcast<f32>(w1.x), bitcast<f32>(w1.y));
    background.gradient_angle_or_pattern_height = bitcast<f32>(w1.z);
    background.colors[0].color = Hsla(bitcast<f32>(w1.w), bitcast<f32>(w2.x), bitcast<f32>(w2.y), bitcast<f32>(w2.z));
    background.colors[0].percentage = bitcast<f32>(w2.w);
    background.colors[1].color = Hsla(bitcast<f32>(w3.x), bitcast<f32>(w3.y), bitcast<f32>(w3.z), bitcast<f32>(w3.w));
    background.colors[1].percentage = bitcast<f32>(w4.x);
    background.pad = w4.y;
    return background;
}

fn hsla_to_rgba(hsla: Hsla) -> vec4<f32> {
    let h = hsla.h * 6.0;
    let s = hsla.s;
    let l = hsla.l;
    let a = hsla.a;
    let c = (1.0 - abs(2.0 * l - 1.0)) * s;
    let x = c * (1.0 - abs(h % 2.0 - 1.0));
    let m = l - c / 2.0;
    var color = vec3<f32>(m);
    if (h >= 0.0 && h < 1.0) {
        color.r += c;
        color.g += x;
    } else if (h >= 1.0 && h < 2.0) {
        color.r += x;
        color.g += c;
    } else if (h >= 2.0 && h < 3.0) {
        color.g += c;
        color.b += x;
    } else if (h >= 3.0 && h < 4.0) {
        color.g += x;
        color.b += c;
    } else if (h >= 4.0 && h < 5.0) {
        color.r += c;
        color.b += x;
    } else {
        color.r += c;
        color.b += x;
    }
    return vec4<f32>(color, a);
}

fn srgb_to_linear(srgb: vec3<f32>) -> vec3<f32> {
    let cutoff = srgb < vec3<f32>(0.04045);
    let higher = pow((srgb + vec3<f32>(0.055)) / vec3<f32>(1.055), vec3<f32>(2.4));
    let lower = srgb / vec3<f32>(12.92);
    return select(higher, lower, cutoff);
}

fn linear_to_srgb(linear: vec3<f32>) -> vec3<f32> {
    let cutoff = linear < vec3<f32>(0.0031308);
    let higher = vec3<f32>(1.055) * pow(linear, vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
    let lower = linear * vec3<f32>(12.92);
    return select(higher, lower, cutoff);
}

fn linear_to_srgba(color: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(linear_to_srgb(color.rgb), color.a);
}

fn srgba_to_linear(color: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(srgb_to_linear(color.rgb), color.a);
}

fn linear_srgb_to_oklab(color: vec4<f32>) -> vec4<f32> {
    let l = 0.4122214708 * color.r + 0.5363325363 * color.g + 0.0514459929 * color.b;
    let m = 0.2119034982 * color.r + 0.6806995451 * color.g + 0.1073969566 * color.b;
    let s = 0.0883024619 * color.r + 0.2817188376 * color.g + 0.6299787005 * color.b;
    let l_ = pow(l, 1.0 / 3.0);
    let m_ = pow(m, 1.0 / 3.0);
    let s_ = pow(s, 1.0 / 3.0);
    return vec4<f32>(
        0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_,
        1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_,
        0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_,
        color.a
    );
}

fn oklab_to_linear_srgb(color: vec4<f32>) -> vec4<f32> {
    let l_ = color.r + 0.3963377774 * color.g + 0.2158037573 * color.b;
    let m_ = color.r - 0.1055613458 * color.g - 0.0638541728 * color.b;
    let s_ = color.r - 0.0894841775 * color.g - 1.2914855480 * color.b;
    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;
    return vec4<f32>(
        4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
        -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
        -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
        color.a
    );
}

// Ordered (Bayer 4x4) dither threshold, remapped to [-1, +1].
fn dither_offset(position: vec2<f32>) -> f32 {
    let cell = vec2<u32>(position) & vec2<u32>(3u);
    let z = cell.x ^ cell.y;
    let threshold = ((z & 1u) << 3u) | ((cell.y & 1u) << 2u) | (z & 2u) | ((cell.y & 2u) >> 1u);
    return (f32(threshold) + 0.5) * (1.0 / 8.0) - 1.0;
}

fn prepare_background(background: Background) -> PreparedBackground {
    var result: PreparedBackground;
    result.tag = background.tag;
    result.color1 = vec4<f32>(0.0);
    if (background.tag == 1u) {
        result.color0 = hsla_to_rgba(background.colors[0].color);
        result.color1 = hsla_to_rgba(background.colors[1].color);
        if (background.color_space == 0u) {
            result.color0 = linear_to_srgba(result.color0);
            result.color1 = linear_to_srgba(result.color1);
        } else if (background.color_space == 1u) {
            result.color0 = linear_srgb_to_oklab(result.color0);
            result.color1 = linear_srgb_to_oklab(result.color1);
        }
    } else {
        result.color0 = hsla_to_rgba(background.solid);
    }
    return result;
}

fn background_color(prepared: PreparedBackground, background: Background, bounds_origin: vec2<f32>, bounds_size: vec2<f32>, position: vec2<f32>) -> vec4<f32> {
    var color = prepared.color0;
    if (prepared.tag == 0u) {
        return color;
    }
    if (prepared.tag == 1u) {
        let radians = (background.gradient_angle_or_pattern_height % 360.0 - 90.0) * M_PI_F / 180.0;
        var direction = vec2<f32>(cos(radians), sin(radians));
        if (bounds_size.x > bounds_size.y) {
            direction.y *= bounds_size.y / bounds_size.x;
        } else {
            direction.x *= bounds_size.x / bounds_size.y;
        }
        let extent = select(bounds_size.y, bounds_size.x, abs(direction.x) > abs(direction.y));
        let direction_length = length(direction);
        let span = background.colors[1].percentage - background.colors[0].percentage;
        let offset = 0.5 - background.colors[0].percentage;
        var gradient = vec3<f32>(0.0);
        if (direction_length != 0.0 && extent != 0.0) {
            if (span == 0.0) {
                const STEP: f32 = 1e30;
                gradient = vec3<f32>(direction / (direction_length * extent) * STEP, offset * STEP);
            } else {
                gradient = vec3<f32>(direction / (direction_length * extent * span), offset / span);
            }
        }
        let center = bounds_origin + bounds_size * 0.5;
        let t = clamp(dot(position - center, gradient.xy) + gradient.z, 0.0, 1.0);
        color = mix(prepared.color0, prepared.color1, t);
        if (background.color_space == 1u) {
            color = oklab_to_linear_srgb(color);
        } else {
            color = srgba_to_linear(color);
        }
        let dither = dither_offset(position);
        color = vec4<f32>(color.rgb + dither * 1.0 / 255.0, color.a + dither * 1.5 / 255.0);
    } else if (prepared.tag == 2u) {
        let pattern_height_encoded = background.gradient_angle_or_pattern_height;
        let pattern_width = (pattern_height_encoded / 65535.0) / 255.0;
        let pattern_interval = (pattern_height_encoded % 65535.0) / 255.0;
        let pattern_height = pattern_width + pattern_interval;
        let stripe_angle = M_PI_F / 4.0;
        let stripe_direction = vec2<f32>(cos(stripe_angle), sin(stripe_angle));
        let pattern_period = pattern_height * sin(stripe_angle);
        let threshold = pattern_period * (pattern_width / pattern_height) / 2.0;
        let pattern = dot(position - bounds_origin, stripe_direction) % pattern_period;
        let distance = min(pattern, pattern_period - pattern) - threshold;
        color.a *= clamp(0.5 - distance, 0.0, 1.0);
    } else if (prepared.tag == 3u) {
        let cell_size = background.gradient_angle_or_pattern_height;
        let relative_position = position - bounds_origin;
        let x_index = floor(relative_position.x / cell_size);
        let y_index = floor(relative_position.y / cell_size);
        color.a *= clamp((x_index + y_index) % 2.0, 0.0, 1.0);
    }
    return color;
}

@fragment
fn fs_main(input: VertexOut) -> @location(0) vec4<f32> {
    // Pick the corner radius for the quadrant this fragment is in.
    let top = mix(input.radii.x, input.radii.y, step(0.0, input.local.x));
    let bottom = mix(input.radii.w, input.radii.z, step(0.0, input.local.x));
    let radius = mix(top, bottom, step(0.0, input.local.y));

    let q = abs(input.local) - input.half_size + vec2<f32>(radius, radius);
    let distance = min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0, 0.0))) - radius;

    // One device pixel of antialiasing.
    let aa = 1.0;
    let inside = clamp(0.5 - distance / aa, 0.0, 1.0);

    let background = build_background(input.background_words0, input.background_words1, input.background_words2, input.background_words3, input.background_words4);
    let prepared = prepare_background(background);
    let bounds_origin = input.center - input.half_size;
    let position = input.center + input.local;
    var color = background_color(prepared, background, bounds_origin, input.half_size * 2.0, position);
    if (input.border.x > 0.0) {
        let inner = clamp(0.5 - (distance + input.border.x) / aa, 0.0, 1.0);
        let border_mask = clamp(inside - inner, 0.0, 1.0);
        color = mix(color, input.border_color, border_mask);
    }
    return vec4<f32>(color.rgb, color.a * inside);
}
