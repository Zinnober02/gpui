// Blurred rounded-rectangle shadow, following gpui_wgpu's shadow shader: the vertex
// stage prepares Levien's blurred-rounded-rect approximation, the fragment stage
// turns the distance to the shape into coverage and paints the element's inset
// complement when the shadow is inset.

const M_PI_F: f32 = 3.1415926;

struct VertexIn {
    @location(0) position: vec2<f32>,
    @location(1) shape_local: vec2<f32>,
    @location(2) shape_half_size: vec2<f32>,
    @location(3) shape_corner_radii: vec4<f32>,
    @location(4) bounds_local: vec2<f32>,
    @location(5) bounds_half_size: vec2<f32>,
    @location(6) bounds_corner_radii: vec4<f32>,
    @location(7) blur_and_inset: vec2<f32>,
    @location(8) color: vec4<f32>,
};

struct PreparedBlurredRoundedRect {
    shape: vec4<f32>,
    r1: vec4<f32>,
    exponent: vec4<f32>,
    scale: vec4<f32>,
}

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) shape_local: vec2<f32>,
    @location(1) bounds_local: vec2<f32>,
    @location(2) @interpolate(flat) color: vec4<f32>,
    @location(3) @interpolate(flat) shape_half_size: vec2<f32>,
    @location(4) @interpolate(flat) shape_corner_radii: vec4<f32>,
    @location(5) @interpolate(flat) bounds_half_size: vec2<f32>,
    @location(6) @interpolate(flat) bounds_corner_radii: vec4<f32>,
    @location(7) @interpolate(flat) blur_radius: f32,
    @location(8) @interpolate(flat) inset: f32,
    @location(9) @interpolate(flat) blur_shape: vec4<f32>,
    @location(10) @interpolate(flat) blur_r1: vec4<f32>,
    @location(11) @interpolate(flat) blur_exponent: vec4<f32>,
    @location(12) @interpolate(flat) blur_scale: vec4<f32>,
};

struct Corners {
    top_left: f32,
    top_right: f32,
    bottom_right: f32,
    bottom_left: f32,
}

fn pick_corner_radius(center_to_point: vec2<f32>, radii: Corners) -> f32 {
    if (center_to_point.x < 0.0) {
        if (center_to_point.y < 0.0) {
            return radii.top_left;
        } else {
            return radii.bottom_left;
        }
    } else {
        if (center_to_point.y < 0.0) {
            return radii.top_right;
        } else {
            return radii.bottom_right;
        }
    }
}

fn quad_sdf_impl(corner_center_to_point: vec2<f32>, corner_radius: f32) -> f32 {
    if (corner_radius == 0.0) {
        return max(corner_center_to_point.x, corner_center_to_point.y);
    } else {
        let signed_distance_to_inset_quad =
            length(max(vec2<f32>(0.0), corner_center_to_point)) +
            min(0.0, max(corner_center_to_point.x, corner_center_to_point.y));
        return signed_distance_to_inset_quad - corner_radius;
    }
}

fn quad_sdf(center_to_point: vec2<f32>, half_size: vec2<f32>, radii: Corners) -> f32 {
    let corner_radius = pick_corner_radius(center_to_point, radii);
    let corner_to_point = abs(center_to_point) - half_size;
    let corner_center_to_point = corner_to_point + corner_radius;
    return quad_sdf_impl(corner_center_to_point, corner_radius);
}

fn corners(radii: vec4<f32>) -> Corners {
    return Corners(radii.x, radii.y, radii.z, radii.w);
}

fn erf7(input: f32) -> f32 {
    let x = clamp(input, -10.0, 10.0) * (2.0 / sqrt(M_PI_F));
    let xx = x * x;
    let y = x + (0.24295 + (0.03395 + 0.0104 * xx) * xx) * (x * xx);
    return y / sqrt(1.0 + y * y);
}

fn prepare_blurred_rounded_rect(size: vec2<f32>, radii: Corners, sigma: f32) -> PreparedBlurredRoundedRect {
    let s = max(sigma * sqrt(2.0), 1e-6);
    let s_inv = 1.0 / s;
    let min_edge = min(size.x, size.y);
    let r_max = 0.5 * min_edge;
    let radii_vec = vec4<f32>(radii.top_left, radii.top_right, radii.bottom_right, radii.bottom_left);
    let r0 = min(sqrt(radii_vec * radii_vec + 1.15 * 1.15 * s * s), vec4<f32>(r_max));
    let r1 = min(sqrt(radii_vec * radii_vec + 4.0 * s * s), vec4<f32>(r_max));
    let half_extent = 0.5 * s_inv * size;
    let delta = 1.25 * s * (exp(-half_extent.x * half_extent.x) - exp(-half_extent.y * half_extent.y));
    let adjusted_size = vec2<f32>(size.x + min(delta, 0.0), size.y - max(delta, 0.0));
    let peak = s_inv * 0.5 * (max(adjusted_size.x, adjusted_size.y) - 0.5 * radii_vec);
    var output: PreparedBlurredRoundedRect;
    output.shape = vec4<f32>(0.5 * adjusted_size, s_inv, min_edge);
    output.r1 = r1;
    output.exponent = 2.0 * r1 / r0;
    output.scale = 0.5 * vec4<f32>(erf7(peak.x), erf7(peak.y), erf7(peak.z), erf7(peak.w));
    return output;
}

fn pick_corner(center_to_point: vec2<f32>, values: vec4<f32>) -> f32 {
    return pick_corner_radius(center_to_point, Corners(values.x, values.y, values.z, values.w));
}

fn blurred_rounded_rect(center_to_point: vec2<f32>, prepared: PreparedBlurredRoundedRect) -> f32 {
    let r1 = pick_corner(center_to_point, prepared.r1);
    let exponent = pick_corner(center_to_point, prepared.exponent);
    let scale = pick_corner(center_to_point, prepared.scale);
    let s_inv = prepared.shape.z;
    let min_edge = prepared.shape.w;
    let p0 = abs(center_to_point) - (prepared.shape.xy - r1);
    let p1 = max(p0, vec2<f32>(0.0));
    var d_pos: f32;
    if (p1.x > 0.0 && p1.y > 0.0) {
        d_pos = pow(pow(p1.x, exponent) + pow(p1.y, exponent), 1.0 / exponent);
    } else {
        d_pos = p1.x + p1.y;
    }
    let d_neg = min(max(p0.x, p0.y), 0.0);
    let d = d_pos + d_neg - r1;
    return scale * (erf7(s_inv * (min_edge + d)) - erf7(s_inv * d));
}

@vertex
fn vs_main(input: VertexIn) -> VertexOut {
    var output: VertexOut;
    output.position = vec4<f32>(input.position, 0.0, 1.0);
    output.shape_local = input.shape_local;
    output.bounds_local = input.bounds_local;
    output.color = input.color;
    output.shape_half_size = input.shape_half_size;
    output.shape_corner_radii = input.shape_corner_radii;
    output.bounds_half_size = input.bounds_half_size;
    output.bounds_corner_radii = input.bounds_corner_radii;
    output.blur_radius = input.blur_and_inset.x;
    output.inset = input.blur_and_inset.y;
    let blur = prepare_blurred_rounded_rect(
        input.shape_half_size * 2.0,
        corners(input.shape_corner_radii),
        input.blur_and_inset.x,
    );
    output.blur_shape = blur.shape;
    output.blur_r1 = blur.r1;
    output.blur_exponent = blur.exponent;
    output.blur_scale = blur.scale;
    return output;
}

@fragment
fn fs_main(input: VertexOut) -> @location(0) vec4<f32> {
    var alpha: f32;
    if (input.blur_radius == 0.0) {
        let distance = quad_sdf(input.shape_local, input.shape_half_size, corners(input.shape_corner_radii));
        alpha = clamp(0.5 - distance, 0.0, 1.0);
    } else {
        let blur = PreparedBlurredRoundedRect(input.blur_shape, input.blur_r1, input.blur_exponent, input.blur_scale);
        alpha = blurred_rounded_rect(input.shape_local, blur);
    }
    if (input.inset != 0.0) {
        alpha = 1.0 - alpha;
        let element_distance = quad_sdf(input.bounds_local, input.bounds_half_size, corners(input.bounds_corner_radii));
        alpha *= clamp(0.5 - element_distance, 0.0, 1.0);
    }
    return vec4<f32>(input.color.rgb, input.color.a * alpha);
}
