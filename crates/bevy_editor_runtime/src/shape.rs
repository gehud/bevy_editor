//! Shape files: `.shape`, a basic shape with its sizes. It loads as a [`Mesh`].

use std::any::TypeId;

use bevy::{
    asset::{AssetLoader, LoadContext, io::Reader},
    prelude::*,
    reflect::CreateTypeData,
};

use crate::{
    asset_file::{self, AssetDraft, AssetFile},
    field::ReflectVariantDefaults,
};

const EXTENSION: &str = "shape";

/// Sizes are at least this, because a mesh without a size has no usable normals.
const SMALLEST: f32 = 0.0001;

/// The content of a shape file. Other assets and components use the [`Mesh`] that it makes.
#[derive(Asset, Reflect, Clone, Default, Debug, PartialEq)]
#[reflect(Default)]
#[type_path = "bevy_editor::shape"]
pub struct Shape {
    pub form: Form,
}

/// All sizes are in meters. Shapes stand upright, with their center at the origin.
#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default, VariantDefaults)]
#[type_path = "bevy_editor::shape"]
pub enum Form {
    Cuboid {
        size: Vec3,
    },
    Sphere {
        radius: f32,
    },
    /// Flat, and seen from above.
    Plane {
        size: Vec2,
    },
    Cylinder {
        radius: f32,
        height: f32,
    },
    /// The height is that of the part between the round ends.
    Capsule {
        radius: f32,
        height: f32,
    },
    Cone {
        radius: f32,
        height: f32,
    },
    /// A tube bent to a ring. The radius of the ring goes to the middle of the tube.
    Torus {
        ring_radius: f32,
        tube_radius: f32,
    },
}

/// The same sizes as the shapes of **Add Entity**.
const FORMS: [Form; 7] = [
    Form::Cuboid { size: Vec3::ONE },
    Form::Sphere { radius: 0.5 },
    Form::Plane {
        size: Vec2::splat(10.0),
    },
    Form::Cylinder {
        radius: 0.5,
        height: 1.0,
    },
    Form::Capsule {
        radius: 0.5,
        height: 1.0,
    },
    Form::Cone {
        radius: 0.5,
        height: 1.0,
    },
    Form::Torus {
        ring_radius: 0.375,
        tube_radius: 0.125,
    },
];

impl Default for Form {
    fn default() -> Self {
        let [cuboid, ..] = FORMS;
        cuboid
    }
}

impl CreateTypeData<Form> for ReflectVariantDefaults {
    fn create_type_data(_: ()) -> Self {
        Self(|index| Some(Box::new(FORMS.get(index)?.clone())))
    }
}

impl Shape {
    pub fn mesh(&self) -> Mesh {
        let size = |value: f32| {
            if value.is_finite() {
                value.max(SMALLEST)
            } else {
                SMALLEST
            }
        };
        match self.form {
            Form::Cuboid {
                size: Vec3 { x, y, z },
            } => Cuboid::new(size(x), size(y), size(z)).into(),
            Form::Sphere { radius } => Sphere::new(size(radius)).into(),
            Form::Plane {
                size: Vec2 { x, y },
            } => {
                let plane = Plane3d::default().mesh();
                plane.size(size(x), size(y)).build()
            }
            Form::Cylinder { radius, height } => Cylinder::new(size(radius), size(height)).into(),
            Form::Capsule { radius, height } => Capsule3d::new(size(radius), size(height)).into(),
            Form::Cone { radius, height } => Cone::new(size(radius), size(height)).into(),
            Form::Torus {
                ring_radius,
                tube_radius,
            } => Torus {
                minor_radius: size(tube_radius),
                major_radius: size(ring_radius),
            }
            .into(),
        }
    }
}

pub fn register(app: &mut App) {
    let file = AssetFile {
        asset_type: TypeId::of::<Mesh>(),
        // The sizes cannot be read back from a mesh. They come from the file.
        copy: |_, _| None,
        is_shown: |_, world, id, shape| {
            let mesh = world
                .get_resource::<Assets<Mesh>>()
                .and_then(|meshes| meshes.get(id.typed::<Mesh>()));
            let shape = shape.downcast_ref::<Shape>();
            mesh.zip(shape)
                .is_none_or(|(mesh, shape)| *mesh == shape.mesh())
        },
        write_draft: |world, entity, id, _| {
            let draft = world.get::<AssetDraft<Shape>>(entity);
            let Some(mesh) = draft.map(|draft| draft.0.mesh()) else {
                return;
            };
            if let Some(mut asset) = world
                .resource_mut::<Assets<Mesh>>()
                .get_mut(id.typed::<Mesh>())
            {
                *asset = mesh;
            }
        },
        watch: asset_file::watch::<Mesh>,
        ..AssetFile::new::<Shape>(EXTENSION)
    };
    asset_file::register_format::<Shape>(app, file);
    let registry = app.world().resource::<AppTypeRegistry>().clone();
    app.register_asset_loader(ShapeLoader(registry));
}

pub fn is_shape(path: &std::path::Path) -> bool {
    asset_file::has_extension(path, EXTENSION)
}

#[derive(TypePath)]
#[type_path = "bevy_editor::shape"]
struct ShapeLoader(AppTypeRegistry);

impl AssetLoader for ShapeLoader {
    type Asset = Mesh;
    type Settings = ();
    type Error = BevyError;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _: &(),
        context: &mut LoadContext<'_>,
    ) -> Result<Mesh, BevyError> {
        let shape: Shape = asset_file::read(&self.0, reader, context).await?;
        Ok(shape.mesh())
    }

    fn extensions(&self) -> &[&str] {
        &[EXTENSION]
    }
}

#[cfg(test)]
mod tests {
    use bevy::{asset::LoadState, mesh::VertexAttributeValues, reflect::enums::Enum};

    use super::*;
    use crate::compat::PathCollector;

    fn size(shape: &Shape) -> Vec3 {
        let mesh = shape.mesh();
        let Some(VertexAttributeValues::Float32x3(points)) =
            mesh.attribute(Mesh::ATTRIBUTE_POSITION)
        else {
            panic!("no points");
        };
        let points = || points.iter().map(|point| Vec3::from(*point));
        points().reduce(Vec3::max).unwrap() - points().reduce(Vec3::min).unwrap()
    }

    #[test]
    fn every_form_has_its_own_defaults_and_size() {
        let expected = [
            Vec3::ONE,
            Vec3::ONE,
            Vec3::new(10.0, 0.0, 10.0),
            Vec3::ONE,
            Vec3::new(1.0, 2.0, 1.0),
            Vec3::ONE,
            Vec3::new(1.0, 0.25, 1.0),
        ];
        let ReflectVariantDefaults(defaults) = CreateTypeData::<Form>::create_type_data(());
        for (index, expected) in expected.into_iter().enumerate() {
            let form = defaults(index).unwrap();
            let form = form.as_any().downcast_ref::<Form>().unwrap().clone();
            assert_eq!(form.variant_index(), index);
            let size = size(&Shape { form });
            assert!(size.abs_diff_eq(expected, 0.02), "{index}: {size}");
        }
        assert!(defaults(expected.len()).is_none());
    }

    #[test]
    fn unusable_sizes_still_make_a_mesh() {
        for radius in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            for form in [
                Form::Sphere { radius },
                Form::Cone {
                    radius,
                    height: radius,
                },
                Form::Torus {
                    ring_radius: radius,
                    tube_radius: radius,
                },
            ] {
                assert!(size(&Shape { form }).is_finite());
            }
        }
    }

    #[test]
    fn files_load_as_meshes() {
        let folder = tempfile::tempdir().unwrap();
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin {
                file_path: folder.path().to_string_lossy().into_owned(),
                ..default()
            },
        ))
        .init_asset::<Mesh>();
        register(&mut app);
        let shape = Shape {
            form: Form::Cylinder {
                radius: 0.6,
                height: 0.8,
            },
        };
        {
            let registry = app.world().resource::<AppTypeRegistry>().read();
            let format = AssetFile::find(&registry, "turret.shape".as_ref()).unwrap();
            let text = format.encode(&registry, &shape).unwrap();
            assert_eq!(
                text,
                "// bevy_editor_asset_version 1\n(\n    form: Cylinder(radius:0.6,height:0.8),\n)\n"
            );
            let mut paths = PathCollector::default();
            let read = format.decode(&registry, text.as_bytes(), &mut paths);
            assert_eq!(*read.unwrap().downcast::<Shape>().unwrap(), shape);
            std::fs::write(folder.path().join("turret.shape"), text).unwrap();
        }
        let server = app.world().resource::<AssetServer>().clone();
        let mesh: Handle<Mesh> = server.load("turret.shape");
        for _ in 0..1000 {
            app.update();
            match server.load_state(&mesh) {
                LoadState::Loaded => break,
                LoadState::Failed(error) => panic!("{error}"),
                _ => std::thread::sleep(std::time::Duration::from_millis(2)),
            }
        }
        let meshes = app.world().resource::<Assets<Mesh>>();
        assert_eq!(meshes.get(&mesh), Some(&shape.mesh()));
    }
}
