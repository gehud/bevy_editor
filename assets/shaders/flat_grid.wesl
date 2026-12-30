// The grid of the 2D viewports: lines at every step, single units when they are large enough to
// see, and the two axes. The mesh is a unit quad that always covers the whole view.

import bevy_sprite_render::mesh2d::view_bindings::view;

struct FlatGridSettings {
    color: vec4<f32>,
    x_axis_color: vec4<f32>,
    y_axis_color: vec4<f32>,
    /// World units between lines.
    step: f32,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> grid: FlatGridSettings;

struct Vertex {
    @location(0) position: vec3<f32>,
}

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) world_position: vec2<f32>,
}

@vertex
fn vertex(vertex: Vertex) -> VertexOutput {
    let corner = vec4<f32>(vertex.position.xy * 2.0, 1.0, 1.0);
    var out: VertexOutput;
    out.clip_position = corner;
    out.world_position = (view.world_from_clip * corner).xy;
    return out;
}

/// Lines `spacing` apart, about one pixel wide. They fade out where they get too close.
fn lines(point: vec2<f32>, spacing: f32) -> f32 {
    let cell = point / spacing;
    let width = fwidth(cell);
    let distance = abs(fract(cell - 0.5) - 0.5) / width;
    let coverage = 1.0 - min(min(distance.x, distance.y), 1.0);
    return coverage * (1.0 - smoothstep(0.06, 0.16, max(width.x, width.y)));
}

fn axis_line(coord: f32) -> f32 {
    return 1.0 - min(abs(coord) / fwidth(coord) / 1.5, 1.0);
}

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let point = in.world_position;
    let units = lines(point, 1.0) * 0.4;
    let steps = lines(point, grid.step) * 0.8;
    let blocks = lines(point, grid.step * 8.0) * 1.6;
    let blocks_of_blocks = lines(point, grid.step * 64.0) * 1.6;
    var color = grid.color;
    color.a *= max(max(units, steps), max(blocks, blocks_of_blocks));
    color = mix(color, grid.x_axis_color, axis_line(point.y));
    color = mix(color, grid.y_axis_color, axis_line(point.x));
    if color.a <= 0.001 {
        discard;
    }
    return color;
}
