// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::Graph;

fn attributes(graph: &Graph) -> Option<&serde_json::Value> {
    graph.source_root.as_ref()?.get("attributes")
}

/// Go checks whether WidthAttr or HeightAttr is present, even for zero.
pub(crate) fn has_authored_dimensions(graph: &Graph) -> bool {
    attributes(graph).is_some_and(|attrs| !attrs["width"].is_null() || !attrs["height"].is_null())
}

pub(crate) fn has_non_rectangular_shape(graph: &Graph) -> bool {
    attributes(graph)
        .and_then(|attrs| attrs["shape"]["value"].as_str())
        .is_some_and(|shape| !matches!(shape, "" | "rectangle"))
}
