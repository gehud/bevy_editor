//! Rewrite external glTF buffers and images with Bevy's asset URI resolution rules.

use std::path::{Path, PathBuf};

use bevy::asset::AssetPath;
use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str, utf8_percent_encode};

use super::{AssetPathChange, Error};

const URI_ESCAPE: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'#')
    .add(b'%')
    .add(b'?')
    .add(b':')
    .add(b'\\');
const GLB_MAGIC: &[u8] = b"glTF";

pub(crate) fn is_model(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|extension| extension.to_str()),
        Some("gltf" | "glb")
    )
}

/// Relative paths of the external buffers and images a model needs.
pub(super) fn dependencies(bytes: &[u8], binary: bool) -> Result<Vec<String>, Error> {
    let json = if binary { glb_chunks(bytes)?.0 } else { bytes };
    let model: serde_json::Value = serde_json::from_slice(json)?;
    let mut paths = Vec::new();
    for section in ["buffers", "images"] {
        for entry in model
            .get(section)
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(uri) = entry.get("uri").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let path = percent_decode_str(uri).decode_utf8()?;
            if !path.starts_with("data:") && !path.contains("://") {
                paths.push(path.into_owned());
            }
        }
    }
    paths.sort_unstable();
    paths.dedup();
    Ok(paths)
}

/// The external images of a model that its materials use, and whether they hold colors, as opposed
/// to other data. `None` if a use is unknown, or an image is used for both.
pub(crate) fn textures(
    bytes: &[u8],
    model: &AssetPath<'static>,
) -> Result<Vec<(AssetPath<'static>, Option<bool>)>, Error> {
    let binary = model.path().extension().is_some_and(|ext| ext == "glb");
    let json = if binary { glb_chunks(bytes)?.0 } else { bytes };
    let json: serde_json::Value = serde_json::from_slice(json)?;
    let mut uses = std::collections::BTreeMap::<u64, Vec<Option<bool>>>::new();
    find_texture_uses(&json["materials"], &mut uses);
    let mut found = std::collections::HashMap::<AssetPath<'static>, Option<bool>>::new();
    for (texture, uses) in uses {
        let source = json["textures"][texture as usize]["source"].as_u64();
        let Some(uri) = source.and_then(|image| json["images"][image as usize]["uri"].as_str())
        else {
            continue;
        };
        let uri = percent_decode_str(uri).decode_utf8()?;
        if uri.starts_with("data:") {
            continue;
        }
        let path = model.resolve_embed_str(&uri)?;
        for color in uses {
            let known = found.entry(path.clone()).or_insert(color);
            if *known != color {
                *known = None;
            }
        }
    }
    Ok(found.into_iter().collect())
}

/// Finds objects such as `"normalTexture": { "index": 2 }`.
fn find_texture_uses(
    value: &serde_json::Value,
    uses: &mut std::collections::BTreeMap<u64, Vec<Option<bool>>>,
) {
    if let Some(list) = value.as_array() {
        for value in list {
            find_texture_uses(value, uses);
        }
    }
    for (key, value) in value.as_object().into_iter().flatten() {
        if key.ends_with("Texture")
            && let Some(index) = value["index"].as_u64()
        {
            uses.entry(index).or_default().push(match key.as_str() {
                "baseColorTexture" | "emissiveTexture" => Some(true),
                "normalTexture" | "occlusionTexture" | "metallicRoughnessTexture" => Some(false),
                _ => None,
            });
        }
        find_texture_uses(value, uses);
    }
}

pub(super) fn rewrite(
    bytes: &[u8],
    old_model: &AssetPath<'static>,
    new_model: &AssetPath<'static>,
    change: &mut AssetPathChange,
) -> Result<Option<Vec<u8>>, Error> {
    let (json, trailer) = if old_model.path().extension().is_some_and(|ext| ext == "glb") {
        let (json, trailer) = glb_chunks(bytes)?;
        (json, Some(trailer))
    } else {
        (bytes, None)
    };
    let mut model: serde_json::Value = serde_json::from_slice(json)?;
    let mut changed = false;
    for section in ["buffers", "images"] {
        let Some(entries) = model
            .get_mut(section)
            .and_then(serde_json::Value::as_array_mut)
        else {
            continue;
        };
        for entry in entries {
            let Some(uri) = entry.get_mut("uri") else {
                continue;
            };
            let Some(text) = uri.as_str() else { continue };
            let decoded = percent_decode_str(text).decode_utf8()?;
            if decoded.starts_with("data:") {
                continue;
            }
            let target = old_model.resolve_embed_str(&decoded)?;
            let replacement = change.rewrite(&target);
            let explicit_source = decoded.contains("://");
            let target = replacement.as_ref().unwrap_or(&target);
            // Files that move together keep their relative paths.
            if new_model.resolve_embed_str(&decoded)? == *target {
                continue;
            }
            if explicit_source || target.source() != new_model.source() {
                *uri = target.to_string().into();
            } else {
                let directory = new_model.path().parent().unwrap_or(Path::new(""));
                *uri = relative_uri(directory, target)?.into();
            }
            changed = true;
        }
    }
    if !changed {
        return Ok(None);
    }
    let mut json = serde_json::to_vec_pretty(&model)?;
    let Some(trailer) = trailer else {
        json.push(b'\n');
        return Ok(Some(json));
    };
    while !json.len().is_multiple_of(4) {
        json.push(b' ');
    }
    let length = u32::try_from(20 + json.len() + trailer.len())?;
    let mut output = Vec::with_capacity(length as usize);
    output.extend_from_slice(GLB_MAGIC);
    output.extend_from_slice(&2_u32.to_le_bytes());
    output.extend_from_slice(&length.to_le_bytes());
    output.extend_from_slice(&(json.len() as u32).to_le_bytes());
    output.extend_from_slice(b"JSON");
    output.extend_from_slice(&json);
    output.extend_from_slice(trailer);
    Ok(Some(output))
}

fn glb_chunks(bytes: &[u8]) -> Result<(&[u8], &[u8]), Error> {
    let header = bytes.get(..20).ok_or("Incomplete GLB header")?;
    let read = |offset| u32::from_le_bytes(header[offset..offset + 4].try_into().unwrap());
    if &header[..4] != GLB_MAGIC
        || read(4) != 2
        || read(8) as usize != bytes.len()
        || &header[16..20] != b"JSON"
    {
        return Err("Invalid GLB header".into());
    }
    let end = 20_usize
        .checked_add(read(12) as usize)
        .ok_or("Invalid GLB JSON length")?;
    let json = bytes.get(20..end).ok_or("Incomplete GLB JSON section")?;
    Ok((json, &bytes[end..]))
}

fn relative_uri(directory: &Path, target: &AssetPath) -> Result<String, Error> {
    let common = directory
        .components()
        .zip(target.path().components())
        .take_while(|(a, b)| a == b)
        .count();
    let mut relative = PathBuf::new();
    for _ in directory.components().skip(common) {
        relative.push("..");
    }
    relative.extend(target.path().components().skip(common));
    let path = relative
        .to_str()
        .ok_or("The glTF dependency path is not UTF-8")?;
    let path = path.replace(std::path::MAIN_SEPARATOR, "/");
    let mut uri = utf8_percent_encode(&path, URI_ESCAPE).to_string();
    if let Some(label) = target.label() {
        uri.push('#');
        uri.push_str(&utf8_percent_encode(label, URI_ESCAPE).to_string());
    }
    Ok(uri)
}
