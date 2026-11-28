// Draw mesh boundaries and silhouette edges as constant-width, depth-tested strips.
import bevy_pbr::render::{
    mesh_functions::{get_world_from_local, mesh_normal_local_to_world},
    mesh_view_bindings::view,
};

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> color: vec4<f32>;

struct Vertex {
    @builtin(instance_index) instance: u32,
    @location(0) start: vec3<f32>,
    @location(1) end: vec3<f32>,
    @location(2) normal_a: vec3<f32>,
    @location(3) normal_b: vec3<f32>,
    @location(4) side: f32,
}

@vertex
fn vertex(edge: Vertex) -> @builtin(position) vec4<f32> {
    let model = get_world_from_local(edge.instance);
    let start = model * vec4(edge.start, 1.0);
    let end = model * vec4(edge.end, 1.0);
    let toward_camera = select(
        view.world_position - (start.xyz + end.xyz) * 0.5,
        view.world_from_view[2].xyz,
        view.clip_from_view[3][3] == 1.0,
    );
    let a_faces_camera = dot(mesh_normal_local_to_world(edge.normal_a, edge.instance), toward_camera) >= 0.0;
    let b_faces_camera = dot(mesh_normal_local_to_world(edge.normal_b, edge.instance), toward_camera) >= 0.0;
    if any(edge.normal_b != vec3(0.0)) && a_faces_camera == b_faces_camera {
        // A degenerate triangle produces no fragments.
        return vec4(0.0, 0.0, 0.0, 1.0);
    }

    var clip = view.clip_from_world * start;
    var opposite = view.clip_from_world * end;
    // Clip against the near plane before dividing by w, including edges crossing the camera.
    let start_inside = clip.w - clip.z;
    let end_inside = opposite.w - opposite.z;
    if start_inside < 0.0 && end_inside < 0.0 {
        return vec4(0.0, 0.0, 0.0, 1.0);
    }
    if start_inside < 0.0 {
        clip = mix(clip, opposite, start_inside / (start_inside - end_inside));
    } else if end_inside < 0.0 {
        opposite = mix(opposite, clip, end_inside / (end_inside - start_inside));
    }
    let delta = (opposite.xy / opposite.w - clip.xy / clip.w) * view.viewport.zw;
    if dot(delta, delta) < 0.0001 {
        return vec4(0.0, 0.0, 0.0, 1.0);
    }
    let along = normalize(delta);
    let across = vec2(-along.y, along.x);
    let offset = (across * edge.side - along) * 2.5 / view.viewport.zw;
    // A small reverse-Z offset keeps an edge visible on the surface that generated it.
    return vec4(clip.xy + offset * clip.w, min(clip.z * 1.0002 + 0.0000001 * clip.w, clip.w), clip.w);
}

@fragment
fn fragment() -> @location(0) vec4<f32> {
    return color;
}
