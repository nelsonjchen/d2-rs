// SPDX-License-Identifier: MPL-2.0
//! D2 v0.10.0 d2lsp/lspserver/colors.go, presentColor.

use super::{Position, RpcError, rpc_error};
use d2_rs_core::ir::equal_fold;
use serde::Deserialize;
use serde::de::{MapAccess, Visitor};
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::borrow::Cow;
use std::fmt;

const DOCUMENT_PARAMS: &str = "textDocumentPositionParams";
const COLOR_PARAMS: &str = "colorPresentationParams";
const REFERENCE_PARAMS: &str = "referenceParams";
const RENAME_PARAMS: &str = "renameParams";

pub(super) struct Params<'a>(Vec<(Cow<'a, str>, &'a RawValue)>);

#[derive(Deserialize)]
#[serde(transparent)]
struct FieldName<'a>(#[serde(borrow)] Cow<'a, str>);

impl<'de> Deserialize<'de> for Params<'de> {
    fn deserialize<D: serde::Deserializer<'de>>(decoder: D) -> Result<Self, D::Error> {
        struct ObjectFields;
        impl<'de> Visitor<'de> for ObjectFields {
            type Value = Params<'de>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                // Go merges repeated struct fields in the order they arrive.
                let mut fields = Vec::new();
                while let Some((FieldName(name), raw)) = map.next_entry()? {
                    fields.push((name, raw));
                }
                Ok(Params(fields))
            }
        }
        decoder.deserialize_map(ObjectFields)
    }
}

impl<'a> Params<'a> {
    pub(super) fn decode(raw: Option<&'a RawValue>) -> Result<Self, RpcError> {
        let raw = raw.ok_or_else(|| rpc_error(-32602, "unexpected end of JSON input"))?;
        Self::object(
            raw,
            DOCUMENT_PARAMS,
            &[],
            "lspserver.textDocumentPositionParams",
        )
    }

    pub(super) fn document(&self) -> Result<(String, Position), RpcError> {
        let mut uri = String::new();
        let mut position = Position::default();
        for (field, value) in &self.0 {
            if equal_fold(field.as_bytes(), b"textDocument") {
                for (name, value) in Self::object(
                    value,
                    DOCUMENT_PARAMS,
                    &[field],
                    "lspserver.textDocumentIdentifier",
                )?
                .0
                {
                    if equal_fold(name.as_bytes(), b"uri") && value.get() != "null" {
                        uri = serde_json::from_str(value.get()).map_err(|_| {
                            type_error(value, DOCUMENT_PARAMS, &[field, &name], "string")
                        })?;
                    }
                }
            } else if equal_fold(field.as_bytes(), b"position") {
                read_position(value, DOCUMENT_PARAMS, "", field, &mut position)?;
            }
        }
        Ok((uri, position))
    }

    pub(super) fn present(&self) -> Result<Value, RpcError> {
        let mut rgba = [0.0; 4];
        let mut start = Position::default();
        let mut end = Position::default();
        for (field, value) in &self.0 {
            if equal_fold(field.as_bytes(), b"color") {
                read_color(value, field, &mut rgba)?;
            } else if equal_fold(field.as_bytes(), b"range") {
                for (name, value) in
                    Self::object(value, COLOR_PARAMS, &[field], "lspserver.lspRange")?.0
                {
                    if equal_fold(name.as_bytes(), b"start") {
                        read_position(value, COLOR_PARAMS, field, &name, &mut start)?;
                    } else if equal_fold(name.as_bytes(), b"end") {
                        read_position(value, COLOR_PARAMS, field, &name, &mut end)?;
                    }
                }
            }
        }
        let [red, green, blue, alpha] = rgba;
        let label = if alpha == 0.0 {
            "transparent".to_owned()
        } else {
            let [r, g, b] = [red, green, blue].map(|value| {
                let channel = value.clamp(0.0, 1.0);
                // csscolorparser RGBA255 uses float multiplication and addition.
                #[cfg(target_arch = "aarch64")]
                let rounded = channel.mul_add(255.0, 0.5);
                #[cfg(not(target_arch = "aarch64"))]
                let rounded = channel * 255.0 + 0.5;
                rounded as u8
            });
            format!("\"#{r:02x}{g:02x}{b:02x}\"")
        };
        Ok(json!([{
            "label": label,
            "textEdit": {"range": {"start": start, "end": end}, "newText": label}
        }]))
    }

    /// referenceParams.Context.IncludeDeclaration.
    pub(super) fn include_declaration(&self) -> Result<bool, RpcError> {
        let mut include = false;
        for (field, value) in &self.0 {
            if !equal_fold(field.as_bytes(), b"context") {
                continue;
            }
            for (name, value) in Self::object(
                value,
                REFERENCE_PARAMS,
                &[field],
                "struct { IncludeDeclaration bool \"json:\\\"includeDeclaration\\\"\" }",
            )?
            .0
            {
                if !equal_fold(name.as_bytes(), b"includeDeclaration") || value.get() == "null" {
                    continue;
                }
                include = match value.get() {
                    "true" => true,
                    "false" => false,
                    _ => {
                        return Err(type_error(value, REFERENCE_PARAMS, &[field, &name], "bool"));
                    }
                };
            }
        }
        Ok(include)
    }

    /// renameParams.NewName.
    pub(super) fn new_name(&self) -> Result<String, RpcError> {
        let mut new_name = String::new();
        for (field, value) in &self.0 {
            if equal_fold(field.as_bytes(), b"newName") && value.get() != "null" {
                new_name = serde_json::from_str(value.get())
                    .map_err(|_| type_error(value, RENAME_PARAMS, &[field], "string"))?;
            }
        }
        Ok(new_name)
    }

    fn object(
        value: &'a RawValue,
        root: &str,
        path: &[&str],
        kind: &str,
    ) -> Result<Self, RpcError> {
        match value.get().as_bytes()[0] {
            b'n' => Ok(Params(Vec::new())),
            b'{' => serde_json::from_str(value.get())
                .map_err(|_| rpc_error(-32602, "invalid document parameters")),
            _ => Err(type_error(value, root, path, kind)),
        }
    }
}

fn read_color(value: &RawValue, field: &str, rgba: &mut [f64; 4]) -> Result<(), RpcError> {
    let channels = ["red", "green", "blue", "alpha"];
    for (name, value) in Params::object(value, COLOR_PARAMS, &[field], "lspserver.lspColor")?.0 {
        if let Some(index) = channels
            .iter()
            .position(|channel| equal_fold(name.as_bytes(), channel.as_bytes()))
            && value.get() != "null"
        {
            rgba[index] = value
                .get()
                .parse::<f64>()
                .ok()
                .filter(|value| value.is_finite())
                .ok_or_else(|| type_error(value, COLOR_PARAMS, &[field, &name], "float64"))?;
        }
    }
    Ok(())
}

fn read_position(
    value: &RawValue,
    root: &str,
    parent: &str,
    field: &str,
    position: &mut Position,
) -> Result<(), RpcError> {
    for (name, value) in Params::object(value, root, &[parent, field], "lspserver.lspPosition")?.0 {
        if value.get() == "null" {
            continue;
        }
        let target = if equal_fold(name.as_bytes(), b"line") {
            &mut position.line
        } else if equal_fold(name.as_bytes(), b"character") {
            &mut position.character
        } else {
            continue;
        };
        *target = value
            .get()
            .parse::<i64>()
            .map_err(|_| type_error(value, root, &[parent, field, &name], "int"))?;
    }
    Ok(())
}

fn type_error(value: &RawValue, root: &str, path: &[&str], kind: &str) -> RpcError {
    let token = value.get();
    let input: Cow<'_, str> = match token.as_bytes()[0] {
        b't' | b'f' => "bool".into(),
        b'"' => "string".into(),
        b'[' => "array".into(),
        b'{' => "object".into(),
        _ if matches!(kind, "int" | "float64") => format!("number {token}").into(),
        _ => "number".into(),
    };
    let target = if path.is_empty() {
        format!("Go value of type {kind}")
    } else {
        let path = path
            .iter()
            .copied()
            .filter(|name| !name.is_empty())
            .collect::<Vec<_>>()
            .join(".");
        format!("Go struct field {root}.{path} of type {kind}")
    };
    rpc_error(
        -32602,
        format!("json: cannot unmarshal {input} into {target}"),
    )
}
