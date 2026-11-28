// SPDX-License-Identifier: MPL-2.0
use std::io::Write;
use std::process::{Command, Stdio};

fn assert_elk_svg(source: &str, expected: &[(&str, &str)]) {
    for &(direction, digest) in expected {
        let mut child = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
            .args(["--layout=elk", "--omit-version", "-", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        write!(
            child.stdin.take().unwrap(),
            "direction: {direction}\n{source}"
        )
        .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let actual = ring::digest::digest(&ring::digest::SHA256, &output.stdout)
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        assert_eq!(actual, digest, "{direction}: {source}");
    }
}

#[test]
fn elk_nested_crossings_keep_saved_long_edge_targets() {
    // Complete SVGs from pinned D2 v0.10.0, --layout=elk --omit-version.
    // elk-go v0.3.2 intermediate/sort_by_input_model.go LongEdgeTargetNode
    // checks the helper's saved target before walking its outgoing edges.
    assert_elk_svg(
        "b.n3 -> a.c.a.n17\nb.a.b.n13 -> c.n2\na.b.n40 -> b.n3: e24\n\
         a.c.a.n17 -> b.a.n38\nc.a.n44 -> a.b.a.n5\nn28 -> a.b.a.n21\n",
        &[
            (
                "down",
                "81fcda468634eb7a6e2e1df3e526f61e8964e58d6c7ba32e6028ec23d1469270",
            ),
            (
                "up",
                "d5243e3c840e29895a8be36695e985a4ed406d26249a3e19d544c2315817cfc2",
            ),
            (
                "right",
                "b1d5f6b9ee9fdd4131cd7d864cd457efea6a7177f60a9bf2d96667c05867f14f",
            ),
            (
                "left",
                "77fad7ef99fe08774c6cafff6311aaeaa60fd322c5ff87b4bfd8c21eeaed1960",
            ),
        ],
    );
}

#[test]
fn elk_parallel_labels_and_hidden_loop_keep_bottom_up_sweep() {
    // Pinned elk-go p3order/layer_sweep_type_decider.go UseBottomUp walks
    // NodeOutgoingEdges: the self-loop's detached ports do not contribute
    // influence. Go counts 10 random paths and eight hierarchical paths.
    assert_elk_svg(
        "s: {o -> p: charge; o -> p: refund; o -> p: void; p -> p: retry}\n\
         g -> s.o\ng -> s.a\n",
        &[
            (
                "down",
                "5855b4b7231b34393df3dfc3cb97d276c6fb5576a3ac1064066478e7e2082517",
            ),
            (
                "up",
                "8ebd7834ac3730537e0463830f701fc244d204cf1ee9e01bab6e00d7cb2cc9af",
            ),
            (
                "right",
                "8bcd0c4f13795fda56ef267488f03f5f9db9774908bd6ef0274dcb34d67d2507",
            ),
            (
                "left",
                "1ab6c93bd1ba7708c29387de9662b7ff3a005d3b74a098e73bc47cffc1de4d44",
            ),
        ],
    );
}

#[test]
fn elk_hidden_loops_do_not_prevent_boundary_layer_constraints() {
    // Pinned elk-go intermediate/layer_constraint_preprocessor.go tests the
    // attached ports after hiding boundary edges. A detached self-loop does
    // not stop the adjacent node inheriting FIRST/LAST from that boundary.
    assert_elk_svg(
        "n0: {n1; n2}\nn0 -> n0\nn0 -> n0.n1\nn0 -> n0.n2\nn0.n2 -> n0.n2\n",
        &[
            (
                "down",
                "b49b5d3fbba4d48936831e00352a1617b3a5911aa3fe13a85537b6876e88d567",
            ),
            (
                "right",
                "b955e6081720a5f7e4d8bff8259079f1a1f1da483480aa0df36cc9c111c5f72a",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n1; n2}\nn3\nn0.n2 -> n3: e0\nn0 -> n3: e1\n\
         n0.n2 -> n0.n2: e2\nn3 -> n0.n1: e3\n",
        &[
            (
                "down",
                "13d9cfb5b99e78b014887a34c78910c2a0bf27a0814ba670ef42064c007affd3",
            ),
            (
                "right",
                "47aff3b4274f2d70f25ca85ef4294f1aacccfd110c8f7c0a0a3def02a88f252f",
            ),
        ],
    );
}

#[test]
fn elk_compound_loop_keeps_detached_hierarchy_port_in_routing_order() {
    // Pinned elk-go selfloop_preprocessor.go keeps hierarchical ports attached;
    // loops/ordering/port_restorer.go preserves them when PortsHidden is false.
    // RoutingDirector includes the temporarily unconnected port in its penalty.
    // Complete SVGs from pinned D2 v0.10.0, --layout=elk --omit-version.
    assert_elk_svg(
        "n0: {n1}\nn0 -> n0\nn0.n1 -> n0\n",
        &[
            (
                "down",
                "2ea46d58fd65692ccdf594068241c24ee31aa01335b0a762181b84519e9c1dbc",
            ),
            (
                "up",
                "57d04135c7951d4c82db5d2e5a8798da30b865e1d8ebf65073755ef97de1b5fb",
            ),
            (
                "right",
                "004b8cc2b880705d7b8f230c67835667c425aaabcd0377cd83e200e4f5e633ab",
            ),
            (
                "left",
                "25f9dbe4038a3f5396313af7693539f4b9c261efd161b9ce0ce7e78cecec5506",
            ),
        ],
    );
}

#[test]
fn elk_compound_loop_preserves_all_transferred_port_positions() {
    // Pinned elk-go hierarchical_ports.go transferHierarchyGraphToNode copies
    // every external dummy, including self-loop ports. label_and_node_size.go
    // ProcessLabelAndNodeSizes preserves their fixed along-side coordinates.
    // Complete SVGs from pinned D2 v0.10.0, --layout=elk --omit-version.
    assert_elk_svg(
        "n0\nn1: {n2}\nn0 -> n1\nn1 -> n1\nn1 -> n1.n2\n",
        &[
            (
                "down",
                "5467c985613a8d0a69d1d1f6f573917643f3aa0534da7f6e60a3f1bed04ef205",
            ),
            (
                "up",
                "4effc340922b96c720e38230d9d41bbb7b5efccb3ef012011a1897a62c3540b0",
            ),
            (
                "right",
                "471042af0970e8a95c05e4e5ffc3c6d9597862938ed20b19e6421829ba1732d0",
            ),
            (
                "left",
                "ff42999f46b5728ddf6882c90ed8f1b5a0c088c20e99b6d7ff5d00c8cdd6ff84",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n1: {n2}}\nn0.n1 -> n0.n1\nn0.n1.n2 -> n0.n1\n",
        &[
            (
                "down",
                "af38cbcaad8dab97ce5b953449e65177b6bcb0bbb7e9232c9583bad7aa909f3c",
            ),
            (
                "up",
                "420f6b06b21fddf6645e8dd43d11e24a7366b1a9a37d0b7debcf58b7ef065155",
            ),
            (
                "right",
                "a80c2a94833663475a93f1a03b80ab33eb64199b024873a90272fa188bb03785",
            ),
            (
                "left",
                "fc8185ee496727bd4eef851a80963f4fc7dff794eeb3856a33195e0caa3c28d0",
            ),
        ],
    );
}

#[test]
fn elk_long_edge_dummies_follow_compound_port_adjacency() {
    // Pinned elk-go intermediate/long_edge.go SplitLongEdges walks node.Ports
    // and each outgoing edge slice. Compound splitting and cycle reversal
    // leave their order different from the edge arena insertion order.
    // Complete SVGs from pinned D2 v0.10.0, --layout=elk --omit-version.
    assert_elk_svg(
        "n0: {n1; n2: {n3}}\nn4\nn4 -> n0.n2.n3\nn0 -> n0.n2\n\
         n0.n2.n3 -> n4\nn0.n2 -> n0.n1\n",
        &[
            (
                "down",
                "a70c3a55d03aa7d740957df4a4c1ec9eab8c45ec44bc71a05a47adb1ab467995",
            ),
            (
                "up",
                "6227ee583acefdf0257f8a033fe28fc4dba29d6cf1190765f219c658ece24d0e",
            ),
            (
                "right",
                "fd72b001db6de0406e3e8862c23e3223d1325cba2625d04fd93640446b8c7c56",
            ),
            (
                "left",
                "35bfd4f3df4f668a4d07b0526609a5211169ea58519505ada3c2f3d4f9a8f3ec",
            ),
        ],
    );
}

#[test]
fn elk_nested_loop_bends_keep_node_local_rounding_before_padding() {
    // Pinned elk-go PostprocessSelfLoops translates node-local bends before
    // Transferrer.edgeLayoutOffsets adds Graph.Offset+Padding. Keeping that
    // order preserves the residual that cancels a fractional graph offset.
    // Complete SVGs from pinned D2 v0.10.0, --layout=elk --omit-version.
    assert_elk_svg(
        "n0: {n1; n2}\nn0.n1 -> n0\nn0.n1 -> n0.n1\n\
         n0.n1 -> n0.n2\nn0.n2 -> n0.n1\n",
        &[
            (
                "down",
                "a4af61bce298a1bcd0d4d761babf3e7c3ecb932cfc429f566b1f15f2af5168d5",
            ),
            (
                "up",
                "12b37af0a3e11703327213b949d2a7da6e21fbcd356c23423c5dad87f52c5c4a",
            ),
            (
                "right",
                "4a433f5b964d29ed0813dccd9b76ff3f1abe6ba37afb26880cad8fb2f9f40159",
            ),
            (
                "left",
                "1aac68550eab50f725535b9c05c50b3feedbc1452ed7dbbd2a0acbe022e67a64",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n1; n2}\nn0.n1 -> n0\nn0.n1 -> n0.n2\n\
         n0.n2 -> n0\nn0.n2 -> n0.n2\n",
        &[
            (
                "down",
                "495fff25087c90d3608c9349e60355d0ac0696cd840d95943aa8d7b4f63d14a1",
            ),
            (
                "up",
                "0b271679550089a415dd3e15b311af522049002b33cbd7d0aea3115baeadd879",
            ),
            (
                "right",
                "5263a0a40c9b15a490846ca956a3ba06a4d21527d0205a75cd454452d35b2194",
            ),
            (
                "left",
                "297f6d7497ddc77776a702a57030efdbdbae16731dba04d231f22b5fa79e0f5a",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n1: {n2}}\nn0 -> n0.n1\nn0.n1 -> n0\nn0.n1 -> n0.n1\n",
        &[
            (
                "down",
                "6d9dd5192ae542839fe705e2adf6bdef7d18fe47e4a477106bc5c3de90c5ce41",
            ),
            (
                "up",
                "0eff5adf7b07b2e488b223cd0df24fb280b5d6f1b63ef65b7da065b608b52aca",
            ),
            (
                "right",
                "50cd9b11d60c469b306a2990030d5b840a1b280b34c2d86fe1320d484977557f",
            ),
            (
                "left",
                "67283375c19e10f1e2105104df1c8c368827de060d503ac033ddc2e3d31b4665",
            ),
        ],
    );
}

#[test]
fn elk_compound_bounds_add_padding_after_measuring_content() {
    // Complete SVGs from pristine pinned D2 v0.10.0, elk-go v0.3.2.
    // ComponentsCompactor measures the unpadded hull; HierarchicalNodeResizer
    // uses GraphActualSize before publishing translated node positions.
    assert_elk_svg(
        "n0: {n1; n2; n3}\nn0.n1 -> n0.n2\nn0.n3 -> n0.n1\nn0.n3 -> n0.n2\n",
        &[
            (
                "down",
                "91234409c026e7e3a01dc1f9652443331c583b85dc325d3d867b3554753d857c",
            ),
            (
                "up",
                "999a32b542242341bb0221e4b6ce218811e16b593dc30e0421fae5f5b9717f68",
            ),
            (
                "right",
                "c793e1fe909b79cc0364333b3d75079a51f0f35519b72658db50b834e47547a8",
            ),
            (
                "left",
                "57aeabca0f46a8c9a634c09e0802400f74b545189267730406582d05ca5ef422",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n1; n2; n3}\nn0.n1 -> n0.n2\nn0.n3 -> n0.n1\nn0.n3 -> n0.n2\nn0 -> n0\n",
        &[
            (
                "down",
                "405f8c4b9d7ce14b59f7683cacb4edf2edea3a4d7d2e44d85593ed6f76421f16",
            ),
            (
                "up",
                "c4c3764bd3d12299c4d13a33f961c6c85d9c5e4799217f1d87772a6cad3f6e2a",
            ),
            (
                "right",
                "3307d693b3b27171f1f698035888ecece0c63ef90fa9f547f3c191bde0c317c1",
            ),
            (
                "left",
                "2ad1fa7c6580a449b28c38c846b306bd27a9fccbcbf784f4069bcc96b63df0d6",
            ),
        ],
    );
    assert_elk_svg(
        "outer: {\nn0: {n1; n2; n3}\nn0.n1 -> n0.n2\nn0.n3 -> n0.n1\nn0.n3 -> n0.n2\n}\n",
        &[
            (
                "down",
                "499b1afde2f3fda5190e75fd005d8c402dc0ff73db297dae6c9f83e816ef9dae",
            ),
            (
                "up",
                "1f1db76f74a8f88e9053f4036c0effdf26abcad8301f69857bb7ebd67f727e50",
            ),
            (
                "right",
                "10eb920000e245689a61905ba44b52c003c81f6b0effe7e833103fd4a45b20c8",
            ),
            (
                "left",
                "dcf1b204c5e88229514b45782c94ee249c154ad151c7eb52a0837e57d1992528",
            ),
        ],
    );
}

#[test]
fn elk_compound_loop_dummies_keep_imported_port_order() {
    // Pinned elk-go compound.go ensureCompoundPortDummies visits imported
    // node ports before SelfLoopPortRestorer changes their perimeter order.
    // Complete SVGs from pinned D2 v0.10.0, --layout=elk --omit-version.
    assert_elk_svg(
        "n1: {n2}\nn1 -> n1: e0\nn1 -> n1: e1\nn1.n2 -> n0: e2\n",
        &[
            (
                "down",
                "ae2d3f99fc03edc71b9c8ef65e419a50d663b6d2bcd76511fa4e915073c45d30",
            ),
            (
                "up",
                "7ff2d17c453a97e3517359559b6c354aa67144b7196b6766dd2c3a7fb1a74fc0",
            ),
            (
                "right",
                "dab5cc0ee568cef230a9e281d1adfe54715c9f83f75b4039a9e3ebbfcafa4e7f",
            ),
            (
                "left",
                "bfa06400e9b52b90ea5f20ef84b0ce11831fb57625ce632511522958a85018f1",
            ),
        ],
    );
    assert_elk_svg(
        "n1: {n2}\nn1 -> n1\nn1 -> n1\nn1.n2 -> n0\n",
        &[
            (
                "down",
                "9546909f6e1b53e2a8122c5c7533f651a1031ae8b98185475bc54b715ebf31d1",
            ),
            (
                "up",
                "c846635d723616652940c49845ee6500fcb41eb9403c9ff91deb2d0637384118",
            ),
            (
                "right",
                "e1f20eaf6df49fe5e375b1af5bc31e0204cd7e450126e8f503caaa4b5001638b",
            ),
            (
                "left",
                "63491881663c907f3473a2635cd7742ecb8724c2c8a157a652964c483b08c21f",
            ),
        ],
    );
    assert_elk_svg(
        "outer: {\n n1: {n2}\n n1 -> n1: retry\n n1 -> n1: fail\n n1 -> n1: recover\n n0 -> n1.n2: request\n}\n",
        &[
            (
                "down",
                "4f331759fbd4c84b65d90e7f114c0ad8a54cdbbf0ac86a3255561f992a97257b",
            ),
            (
                "up",
                "2843753f7b828fa5ad3525dded7444bf54124b993ca244b2b69f8cd08d367a5e",
            ),
            (
                "right",
                "510db0e48dc8132feca6844b0952241decdf185594775ca27096a1afdf83daae",
            ),
            (
                "left",
                "439344653c131fabb3772dd1cf7aecbcf79bbd2119a5a097b04ab836d0d78d48",
            ),
        ],
    );
}

#[test]
fn elk_crossing_counts_keep_initial_hierarchy_sweep_membership() {
    // Pinned elk-go p3order/graph_info_holder.go freezes UseBottomUp during
    // holder initialization. countCurrentNumberOfCrossings includes the same
    // child scopes even after in-layer dependencies have changed node order.
    // Complete SVGs from pinned D2 v0.10.0, --layout=elk --omit-version.
    assert_elk_svg(
        "n0: {n1; n2: {n4}; n3}\nn0 -> n0.n2.n4: e0\nn0 -> n0.n2.n4: e1\nn0.n2 -> n0.n3: e2\nn0.n3 -> n0.n2: e3\n",
        &[
            (
                "down",
                "bea77f5baa6cbceb99d3ccade488bfa3a83111243868f652fd68b42aca41b7b1",
            ),
            (
                "up",
                "a33f030e80c48d9e4c354aea1aa2ba9a1db56366d7017eeedccefc90e31dbfa5",
            ),
            (
                "right",
                "0134ce231496e4dde3e8cce0acdd4288397fbe8d080a47cea0f7fb67caf771b0",
            ),
            (
                "left",
                "34d6bc6a8924d7cb7f609b3442d1a9295a189f8d17eb5601a3e20ff4938a6d15",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n1; n2: {n4}; n3}\nn0 -> n0.n2.n4: request\nn0 -> n0.n2.n4: retry\nn0.n2 -> n0.n3: e2\nn0.n3 -> n0.n2: e3\n",
        &[
            (
                "down",
                "f5e5424ce5216d0800835eaaeeaabdfa834ef0db7624f377b308b3e05cb52d76",
            ),
            (
                "up",
                "4a076a9525926152421ee62d27f35856634bef843e37092f1a8a8f136cfa8ebe",
            ),
            (
                "right",
                "cbb3f4c21b0b2c06ff71b7bb90654a938d74c43170af5603631b39d8dd81b290",
            ),
            (
                "left",
                "97e62ac750aab4ca683ea27bf9d3f915e1e465da1e308626a1fc8313985fcafb",
            ),
        ],
    );
}

#[test]
fn elk_ancestor_routes_use_transformed_hierarchy_offsets() {
    // Pinned elk-go compound.go changes each segment into the ancestor's
    // reference graph after GraphTransformer; Transferrer.applyEdge removes
    // the base offset from ancestor-source anchors before edgeLayoutOffsets.
    // Complete SVGs from pinned D2 v0.10.0, --layout=elk --omit-version.
    assert_elk_svg(
        "outer: {\nn0: {n1; n2: {n4}; n3}\nn0 -> n0.n2.n4: e0\nn0 -> n0.n2.n4: e1\nn0.n2 -> n0.n3: e2\nn0.n3 -> n0.n2: e3\n}\n",
        &[
            (
                "down",
                "16b9841ea0c58cd48dbdf1e684ffb54457922467f796d0d0f3b0b81c4c5486e5",
            ),
            (
                "up",
                "db852eb891c8541acdc42d743d9e14369ec8ff1bee1f520d1bd1dbf87c040015",
            ),
            (
                "right",
                "a3534e4de1082d736c3bb7996d5ee3b04383b2eed31996d370dbb59f33f421cd",
            ),
            (
                "left",
                "7fa900a7b98cd01e1e6da46430f0f81b879bc8a214a676a0b907bd85ef20b7c1",
            ),
        ],
    );
    assert_elk_svg(
        "outer: {inner: {\nn0: {n1; n2: {n4}; n3}\nn0 -> n0.n2.n4: e0\nn0 -> n0.n2.n4: e1\nn0.n2 -> n0.n3: e2\nn0.n3 -> n0.n2: e3\n}}\n",
        &[
            (
                "down",
                "f37861e62f129cab4d2421f422053b69c095abf02bba794a788f87bb338e4318",
            ),
            (
                "up",
                "25c993b4fce8f3041d79c5f3f07ce6a1bcf1acc0a1b99eee37a1d987bde714fe",
            ),
            (
                "right",
                "22f3e13dde81dac9e2317c0766f2d176bea3683b10949ffc4f664cfec4f4323a",
            ),
            (
                "left",
                "30b166bc9b772e8e41fe41b31d85ace27d9592bfac7c214e7b889137b942b349",
            ),
        ],
    );
    assert_elk_svg(
        "outer: {\nn0: {n1; n2: {n4}; n3}\nn0.n2.n4 -> n0: e0\nn0.n2.n4 -> n0: e1\nn0.n2 -> n0.n3: e2\nn0.n3 -> n0.n2: e3\n}\n",
        &[
            (
                "down",
                "9bea4b693146668431d1ca88fc27d02dc7d9b148443891677a13deebd0ffe10d",
            ),
            (
                "up",
                "fc307c54163338d656cef1a2cf3a384a2f546ca2cfc4e3c85ceb96f5e5a80f69",
            ),
            (
                "right",
                "4b21a69ba5c6c9238ce9e6dd4a20c666e6c54f4302b1cffa5abe896a7785a0d7",
            ),
            (
                "left",
                "bd55226f2e713ae2a6c45e1f8fcb6300d07d73f0b2efb20667e123078ff564e3",
            ),
        ],
    );
}

#[test]
fn elk_ancestor_routes_keep_fractional_source_frame_arithmetic() {
    // Transferrer.applyEdge sums node, port and anchor before edgeLayoutOffsets.
    // Ancestor edges use their contained graph as CoordinateSystemOrigin;
    // reflecting an already joined route changes fractional anchors and labels.
    // Complete SVGs from pinned D2 v0.10.0, --layout=elk --omit-version.
    assert_elk_svg(
        "n0: {n1: {n3; n4}; n2}\nn0.n2 -> n0.n1.n4: e0\nn0.n2 -> n0.n1.n3: e1\nn0.n1.n3 -> n0: e2\nn0.n2 -> n0.n1.n3: e3\n",
        &[
            (
                "down",
                "0303bd5a9a848403a164c48bfd245e16de1b27da6441406eef71a4403f6b52a3",
            ),
            (
                "up",
                "243c3a7b3a890d6b8fedabb875ba41c96d81cc181deb3a7d348c388c5a1824a8",
            ),
            (
                "right",
                "0dbbf713e61a5a5981a26f001729307ac5e48da02e7c262b204546c8bd896bbd",
            ),
            (
                "left",
                "0cf58ac0b63723a54c57633dfa50e46fb4166ce0c540063485b9a8a69b5ba436",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n1: {n3; n4}; n2}\nn0.n1.n3 -> n0.n2: e0\nn0 -> n0.n1.n3: e1\nn0 -> n0.n1.n3: e2\nn0.n1 -> n0.n2: e3\n",
        &[
            (
                "down",
                "48c12ece667e261c8553641d9833783e023af6b2886cf3a0bec712a0fdf32789",
            ),
            (
                "up",
                "e5f45ef566de7955a4e3d9f2b2d56445ce8f4fac64a4f0cdb6dc07da2f4757f7",
            ),
            (
                "right",
                "14ff317bbd062f3803bb8f77b6b7e0fe1398abafa272857ff51a43c657adc61a",
            ),
            (
                "left",
                "edfe7abe2b6c8e36d922300c4dcc400eb4912e57dd4351ddb95a2a3a99d5ba3f",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n1: {n2; n4}; n3}\nn0.n1.n2 -> n0: e0\nn0.n3 -> n0.n1.n2: e1\nn0.n3 -> n0.n1.n2: e2\nn0.n3 -> n0.n1: e3\n",
        &[
            (
                "down",
                "d9b2e7922de6e08445d6e7700e2e5567cb6c122c237442fdd86993fa5244d833",
            ),
            (
                "up",
                "5b41bc6ce93c01c795c7f9f04fd54096bcdd3417fd54158ab5c1c421ff5bafcd",
            ),
            (
                "right",
                "98b9728e06fd6600ab9203fbe0192a2a0311789c46ea78e35e44f6f9e65197a1",
            ),
            (
                "left",
                "81cf5055eb49209b8e468a8b5a3eac5153c41cb7a249aefb14b6e12238cfbf23",
            ),
        ],
    );
}

#[test]
fn elk_root_loop_slots_and_labels_keep_node_local_arithmetic() {
    // Pinned elk-go orthogonal_router.go computeRoutingSlotPositions and
    // routes bends before selfloop_postprocessor.go adds node.Position.
    // Complete SVGs from pinned D2 v0.10.0, --layout=elk --omit-version.
    assert_elk_svg(
        "n0: {n1}\nn2: {n3}\nn4\nn0 -> n2.n3: e0\nn2 -> n2: e1\nn4 -> n2.n3: e2\nn2 -> n2: e3\n",
        &[
            (
                "down",
                "3ff74c02ff83594e15917aa6a205256475ffb9a4dd976daba88e73f38a514dd5",
            ),
            (
                "up",
                "62262c8c96601424f638e8ba94e7cc2daeb31c6ae59aba9895fc1988ffdcb979",
            ),
            (
                "right",
                "cf29456d13339bae6b64e8a797c205a4a0d8e1c6786e1b2024743de9c463c862",
            ),
            (
                "left",
                "ef79595eaecf1f181eca05bc978fe2f669d196b9d35712bb1a332a8227f86956",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n1}\nn2: {n3}\nn4\nn0 -> n2.n3: request\nn2 -> n2: retry\nn4 -> n2.n3: response\nn2 -> n2: recover\n",
        &[
            (
                "down",
                "4831b6b45641f509d1343c8e96eab73443d4593d118168b36ebc293a7202aac6",
            ),
            (
                "up",
                "4fe5ee22a729c2e97ee012de8c4b20aff8a2268a21a5a4f40271cab685a62074",
            ),
            (
                "right",
                "02f9c64240d30f256f4160e0f5959da4f32086eba6a9c42482193b4b7780b42f",
            ),
            (
                "left",
                "d228a8401f1392652fd06460727b7ecca0cfda1364e38796bef3101c4d75ec88",
            ),
        ],
    );
    assert_elk_svg(
        "outer: {\n  n0: {n1}\n  n2: {n3}\n  n4\n  n0 -> n2.n3: e0\n  n2 -> n2: e1\n  n4 -> n2.n3: e2\n  n2 -> n2: e3\n}\n",
        &[
            (
                "down",
                "cf03ce7bcf27eb235aef43ff95919f2e902847a8aa337fd635c640ed2f036f45",
            ),
            (
                "up",
                "8a1f6a3314fcd1bfab016e5e7c2282222db90f9c9346a44fcb1847d1654f4fb6",
            ),
            (
                "right",
                "ff2b72a0e8c3b1625d43e38930e4654035a2012625a383cce3f6114f5cba6ca1",
            ),
            (
                "left",
                "c3b6101460f2d915a42d7bd80b9d42e2612e91c78da312a4488c6882779e626d",
            ),
        ],
    );
}

#[test]
fn elk_hierarchy_routing_continues_the_ordering_random_stream() {
    // Complete SVGs from pristine pinned D2 v0.10.0, elk-go v0.3.2.
    // p3order GraphInfoHolder retains the graph Random property; the P5
    // orthogonal generator continues it when splitting critical cycles.
    assert_elk_svg(
        "n0: {n4}\nn1\nn2\nn3\nn1 -> n2\nn1 -> n3\nn0.n4 -> n2\nn0.n4 -> n3\n",
        &[
            (
                "down",
                "d4f36056a561c0c3ad74d309c7c386abd493d06f9c465953e35df01dcd96af65",
            ),
            (
                "up",
                "92ccbfd5b5b4acb69f3bbd0d3ec2ab825591d53c717fc28c6ae3da47e80181d1",
            ),
            (
                "right",
                "efe7d521c9efc6c73ba5f47e3c4cff68b625a4596236f548a2654df35711bc77",
            ),
            (
                "left",
                "ebc6741c8d5553783137307f641d2467a489eaae4f8ea7f2e3d3073e645b8871",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n4}\nn1\nn2\nn3\nn1 -> n2\nn1 -> n0.n4\nn3 -> n2\nn3 -> n0.n4\n",
        &[
            (
                "down",
                "372bc096c018b32b9f04ccfad3688b81050f28d566187fd5520ea0e0e8706f31",
            ),
            (
                "up",
                "dc4bd9c8e7179e5aba69befa1753cc38cf27ab312f6eb750100324c22dac1210",
            ),
            (
                "right",
                "d448f7da0d6c01ac5dbc96d87a0cd624355930e4231c84b8e15cc636ae252fc3",
            ),
            (
                "left",
                "0d6c936de57c1a65236ec3b2542e29266cba8dc42ef9edfb80357825e724ce1c",
            ),
        ],
    );
    assert_elk_svg(
        "outer: {\nn0: {n4}\nn1\nn2\nn3\nn1 -> n2\nn1 -> n3\nn0.n4 -> n2\nn0.n4 -> n3\n}\n",
        &[
            (
                "down",
                "4cb94019cf049753beed47f311c08b433edcbdf67b2e2ffd11d5a3a5ddc19f23",
            ),
            (
                "up",
                "43c34cd2f9a5254c2c22ab2f5e559481994ac038986f01480fd2b8e7d8bcd09b",
            ),
            (
                "right",
                "2381a03b2944d7cf5098d2300127a780270edb63f057dc0fd6fd8f3c37c6840c",
            ),
            (
                "left",
                "e14dbedd8807b5789dc31a213671a6d8f2817d2d91dc5900ed95462d420f1b07",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n4: worker with a longer label}\nn1\nn2\nn3\nn1 -> n2\nn1 -> n3\nn0.n4 -> n2\nn0.n4 -> n3\n",
        &[
            (
                "down",
                "3e5f4e76e3fe62505f8b7eec208b6be23a4b3033cce7a0f3c321e29945e37d5b",
            ),
            (
                "up",
                "5f78288adef3744e547a10bb3fd39f72b93d0ac216b31558c6da2d1e0197e74f",
            ),
            (
                "right",
                "b151d5659b6f7481c138cc62fd4f846d24173349e678db557d50074ecdf90cdd",
            ),
            (
                "left",
                "aeffce910e28c0cc00cb947e01edaa20fdf08bd54f66cd910e7c40b6b4689d50",
            ),
        ],
    );
}

#[test]
fn elk_compound_content_bounds_preserve_negative_coordinate_extents() {
    // Pinned elk-go v0.3.2 components/components_compactor.go starts the hull's
    // bottomRight at negative infinity. P4 stores normalization in Graph.Offset;
    // zero is not an extra hull point when all routed geometry is negative.
    // Complete SVGs from pristine D2 v0.10.0, --layout=elk --omit-version.
    assert_elk_svg(
        "n0: {n1: {n2}; n3; n4}\nn0.n1 -> n0.n3\nn0.n1.n2 -> n0.n3\nn0.n1.n2 -> n0.n4\nn0.n3 -> n0.n1\n",
        &[
            (
                "down",
                "f3ba0713aa74d44f1730e9058c4a4c6abd7b623bdb99c3c9792b612095f690ad",
            ),
            (
                "up",
                "a1449668724dd1b7ef3d5ba8c1acb1c25460157f36c041ae0bd2810d84c70a7e",
            ),
            (
                "right",
                "581f2fcc2478672a0e5d768f8edfd7218952a5449ef34c40ca117685e5b205b7",
            ),
            (
                "left",
                "0c7fb50f47b3255eab0a09963506145578f2a1bb3847079b9e877d32d8959885",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n1: {n2}; n3; n4}\nn0.n1 -> n0.n3\nn0.n1.n2 -> n0.n3\nn0.n1.n2 -> n0.n4\nn0.n3 -> n0.n1.n2\n",
        &[
            (
                "down",
                "c700eec881956039475456aac468e1c1167b32865979d2decb9948a4bd4992ab",
            ),
            (
                "up",
                "c4146fe0b8cbb39f387751681a453c96aaf6a004fa6e5410dd588ea96bd5a013",
            ),
            (
                "right",
                "66cadb532fd7478069c81b4443ed6ca0a5867ac6aa418d9c131749487c08a6e3",
            ),
            (
                "left",
                "3ae96030909d7414b68074b1bbfb29523b418094064631d6647aec5f207c1958",
            ),
        ],
    );
    assert_elk_svg(
        "outer: {\nn0: {n1: {n2}; n3; n4}\nn0.n1 -> n0.n3\nn0.n1.n2 -> n0.n3\nn0.n1.n2 -> n0.n4\nn0.n3 -> n0.n1\n}\n",
        &[
            (
                "down",
                "d16fa6dcc46723ab4955ebebcd5afe5740cebc4baabc89442b3dd9fc6f31b63c",
            ),
            (
                "up",
                "1eac7c77353da15067cf3131c81c7c8ce8a3437c970fc06145f19e268baa25f8",
            ),
            (
                "right",
                "54778b2771dc40e73ffbffd4792f7f36bd321761172ebf93f0a6691e2d2e57af",
            ),
            (
                "left",
                "05b688ae22fd103c650e0ef968c00f9813ce7a78f81e9b3c94a146f914c65e63",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n1: {n2: a longer label}; n3; n4}\nn0.n1 -> n0.n3\nn0.n1.n2 -> n0.n3\nn0.n1.n2 -> n0.n4\nn0.n3 -> n0.n1\n",
        &[
            (
                "down",
                "1af9bd3cac6ceb76341cf7ffdaa02e009e4c335c61039ae9cd0f60f856ca17fa",
            ),
            (
                "up",
                "9d9ae01eddf84ddbfb40014399996495a5e092f74f632cdc305a262ca52cbf79",
            ),
            (
                "right",
                "1d15382c86dbf3b53646e6557fdae0d0ffd940d8f28cce571727a1d1a7c529ae",
            ),
            (
                "left",
                "ff07cfd8256dadb374a2abb0b1aad15bc384b78e89ed19a299c9f66f878c00e9",
            ),
        ],
    );
}
