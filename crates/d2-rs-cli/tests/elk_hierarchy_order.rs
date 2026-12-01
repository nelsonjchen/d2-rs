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
                "57c65edac483fc03df40b529350c5c283a786ac58dc189cdc73c8139c3a81899",
            ),
            (
                "up",
                "7f5941d17db8d98c5eac6c046194d2fdc6486ce557d20472e9476d6530c82d95",
            ),
            (
                "right",
                "0248206773d0c436daf113380a7aa56f4c645f98bea4c1e1bb9008316f8b009a",
            ),
            (
                "left",
                "2f49663c2b21ca568773eee3db0d05c7dd58e7ed89bbbbac1c982e4aaed87d71",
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
                "6116f52cbe1f85c091db3eadf18b2929f008e60a2f658759cbf3830d78e70263",
            ),
            (
                "up",
                "8e31ba97dd453d9416f415a5c1985d4e33ad958aa2553aa01e686768196144a0",
            ),
            (
                "right",
                "d9de8f2617256d326cc46336a562820a274f7b7d5d1c03edc821f143a3f67b60",
            ),
            (
                "left",
                "6a780f0f61a5fd1a4d4ada989b7e1580fcca47df2c9f7f1702c321a2aeeafa3d",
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
                "73e08d7dba67386c2e37c7cb5da5286c203af65b315eed5a7f52804150d36dda",
            ),
            (
                "right",
                "30d060c1f3238444221c492ef1c80d2f57b99c02463ebdeca072b153117bbfe2",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n1; n2}\nn3\nn0.n2 -> n3: e0\nn0 -> n3: e1\n\
         n0.n2 -> n0.n2: e2\nn3 -> n0.n1: e3\n",
        &[
            (
                "down",
                "34aa29e5e11b09bba77967c90e38f8f57468befaac4403ad3f2c599b99c63a17",
            ),
            (
                "right",
                "5c566cf4dceb5454a17c95184196a9dd4bb115d7ed38e87c512d67c675b1509b",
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
                "fd612edde993e8f4d45f369ee398c7b0212d395898fdc6900fae0fc7c005d535",
            ),
            (
                "up",
                "7117cc9dcb0cb40a1a7007297affaf5ff4098cbfea7810cf53ed23ee7d983f50",
            ),
            (
                "right",
                "a5f7bea4cd223465bff0dcc6cfba3f693848818215ba436c58e059c482de5abc",
            ),
            (
                "left",
                "e1b6acc3f8bb6584b02982c8d7abe03ccc49c2e63276e249a5c78ee04c4fa97f",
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
                "57d3ef78faa5f31dca256cc932c73220f7f91b6d84b6bf42e753f87c17fee525",
            ),
            (
                "up",
                "6cef3f2cc746bc253801325a2c7e3265628036bc1cb8010634d16532e0abf6c2",
            ),
            (
                "right",
                "236e57e6ecb002cacbd16071a94c46eade2a31ff924a88cd18a3b64c46a47854",
            ),
            (
                "left",
                "713d60524c8c7fb1f2477f4ddfe48dd5a6309b08c7fe355e223a2343fd90cd7d",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n1: {n2}}\nn0.n1 -> n0.n1\nn0.n1.n2 -> n0.n1\n",
        &[
            (
                "down",
                "ad73a6b94b057574ef7cc9adbea1c5161371708f533a1ec5c9c4b591b1be3cfe",
            ),
            (
                "up",
                "9d538f6ae5ce6253599701fb27c840083422bf20b1307fbecc7add6b858ea908",
            ),
            (
                "right",
                "db5ab82c7ab196b7a79c63777dda036346b2cde1acaa073bba335ddbe1b62989",
            ),
            (
                "left",
                "4d2c8c082bfc7a78127b5ac3099710365e503a87180009c1ece2c3c23f8ad766",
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
                "a9792c234672361171631d6311b036d1982490a7573ed262ee1595d00389eccf",
            ),
            (
                "up",
                "0c335a026738809e5eaed505f3c8d365c942ef72c3cc8e15843c59c032f1ea66",
            ),
            (
                "right",
                "5e9b991018a6289f1b7a4014912ca12e4721aae183b1464cbb521bc21dbce437",
            ),
            (
                "left",
                "8f51fc7cef1c4c3f2604f7522ed8f967e6387c7fd68b2ab9c048b834e68dce53",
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
                "828ca4b2f8b759e05ba36c8d0e29a4dfa91b5eb4f389b0dd49dd258c7ea42b57",
            ),
            (
                "up",
                "e831ef9f8bb90ec923cb4919d085e1ecd3717ffd3886ce93a48f9f614154f0ee",
            ),
            (
                "right",
                "14fbfb177f3bb66035d8d470471148148be85e0bf5e6f7ef0480b096c866a275",
            ),
            (
                "left",
                "1f829f236c79ba4e9e5a39578dcbb028803f63091001f4e65a7fe8268400a031",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n1; n2}\nn0.n1 -> n0\nn0.n1 -> n0.n2\n\
         n0.n2 -> n0\nn0.n2 -> n0.n2\n",
        &[
            (
                "down",
                "45423d9d99ab125ab6aea8da0fe5b9781bd5e3260b8ba251e2e9e2266eefde85",
            ),
            (
                "up",
                "88e6e41266b41e752804cbd80a5744bbfab5147f15228a53fd4a844c353ecfcd",
            ),
            (
                "right",
                "1a474e343fcfbe5324c53334b43426663259396e9957511bfeadbeb54ef88958",
            ),
            (
                "left",
                "7bf661891c71e20fe33ac25921cd10e07bc8d2795618d397cf4c8751c83a24aa",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n1: {n2}}\nn0 -> n0.n1\nn0.n1 -> n0\nn0.n1 -> n0.n1\n",
        &[
            (
                "down",
                "aff35d3fd1a28a25b47c522fb42b678dfb9a673c0c868e2a4e4277c5d2426d33",
            ),
            (
                "up",
                "d37b687e04930dd0223039ec3d55a909f41558a6b49c90af979d5ad6853b8a20",
            ),
            (
                "right",
                "bfe63888e997e2ef7b7f2251d0910d5b09bb9be088c53d171b921f294ac65cb2",
            ),
            (
                "left",
                "db2d31fb7ed5f130a39e76826a4f6c2f9f04114d607286cd8341ad1b61c13dda",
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
                "6c4f3b0b7dcd6ac7f037a1937e04070703968cd641497e2acf453fb32f5971eb",
            ),
            (
                "up",
                "534885e1ec3c39083da165a2f74db4718c7b6b1dd1b4a6b0df9fcb4104a9b14a",
            ),
            (
                "right",
                "a43a1244bcd15380e8ec82a12b8c1418f44f9d149be0fbf4949e2a2de58c7ede",
            ),
            (
                "left",
                "cfc7b3eb34b6f4685367b5aa75911724ffab0abdd91447dfba202fad9fe98ede",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n1; n2; n3}\nn0.n1 -> n0.n2\nn0.n3 -> n0.n1\nn0.n3 -> n0.n2\nn0 -> n0\n",
        &[
            (
                "down",
                "112ddf33e85e3afc3048a1d093aa4bc1f15cbac549a4363002fb4aa816211dd5",
            ),
            (
                "up",
                "4a69450b3a64a54cc0ae7273ef9a395b9f63562c3eb5de64adf36012fcfefe8c",
            ),
            (
                "right",
                "5a61a755b60ff6360d983b5eb26b919a699249654838702ae09ea5bcc5031e09",
            ),
            (
                "left",
                "98478652c1e8fb7f6d179ca0d00c7e025afdc1a981c254a8e64fbfd35e81bf1c",
            ),
        ],
    );
    assert_elk_svg(
        "outer: {\nn0: {n1; n2; n3}\nn0.n1 -> n0.n2\nn0.n3 -> n0.n1\nn0.n3 -> n0.n2\n}\n",
        &[
            (
                "down",
                "08f3dfa88e60d3ed1936556ca5228e9043a21ee72f4636c28daf4f61aafcb027",
            ),
            (
                "up",
                "4770a181e0da1256912648c13b5b89a55f6d7137326f3eb54aebfbffaac2a225",
            ),
            (
                "right",
                "2428d679fd8d75eeffd436c276e565b635f5082e9f3c0647e803a6eee11750ed",
            ),
            (
                "left",
                "c005e087e193e1c6936d47bbeb9dbd20e76427c29d9f603f64609008ddc22cb6",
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
                "7738df069fad84e0dcbff63e25353231d72ae9fcf4566da55af8a04b4a56ea1d",
            ),
            (
                "up",
                "5d857a3a1f558afe22313088e3a701730e4018b970ef3b1fcc2b86475b53ab61",
            ),
            (
                "right",
                "b77d976e0e0f187d1ef84e6b2955c2127f2648858535b1dc0d3cfaa7d815936d",
            ),
            (
                "left",
                "c0e95c27299a8dab44cc08529b677eb0cf87b38ce212e3ba02e3bf984676e9fd",
            ),
        ],
    );
    assert_elk_svg(
        "n1: {n2}\nn1 -> n1\nn1 -> n1\nn1.n2 -> n0\n",
        &[
            (
                "down",
                "cfaceb57bfa6a68778566cce355d2c339144c886a80b6e06c1a3c7827a202183",
            ),
            (
                "up",
                "f19b7a4b1dbf5735b78ee7dace823dbc9d78c884a4e68225a593f6d34abbdb55",
            ),
            (
                "right",
                "7bf9de9a5b97af0b310b5bf2320b02c9c10bc83fb5ee7ff6692d361a0b4583b8",
            ),
            (
                "left",
                "7df707f1450b2d752cf0d0987265e51decd36205ca4aa11f285dd9dd4fa9829a",
            ),
        ],
    );
    assert_elk_svg(
        "outer: {\n n1: {n2}\n n1 -> n1: retry\n n1 -> n1: fail\n n1 -> n1: recover\n n0 -> n1.n2: request\n}\n",
        &[
            (
                "down",
                "51666de98f83b2a1711bb5528d215efab98a8c0e305cf64bee146543b525b7c0",
            ),
            (
                "up",
                "c3baa840af52fac1f57ea126684b43e7d85d2747b236e68571768e04d7e43cc3",
            ),
            (
                "right",
                "7749bbdea6e23d055ec0f6c395f29f772e753aaa306650f6230b26bec7e6f07e",
            ),
            (
                "left",
                "9ab37196adabfdac1096b3b9ba02b09f5b3f8894a7f4d9cf52ebe14d5f1c5c57",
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
                "cffb970ec695b4e07d198dde76b0207a5e986c7bb899e54141e846b266597d63",
            ),
            (
                "up",
                "8f5d1ffd32a9aa2b70d8e0d3653dd66c6fa38296002dd81210220f1292f96dac",
            ),
            (
                "right",
                "185203f438ed9020874131908ab5db92487c88d46a66e197051f7e980c63316b",
            ),
            (
                "left",
                "e47f773cdb1032896d7806cdb343712d07c08871fc4c55352baa9e1812428958",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n1; n2: {n4}; n3}\nn0 -> n0.n2.n4: request\nn0 -> n0.n2.n4: retry\nn0.n2 -> n0.n3: e2\nn0.n3 -> n0.n2: e3\n",
        &[
            (
                "down",
                "36c3a39bc80716fab28cc4b302191d65b22e444de8ea0fe9ada48fb7b8d50109",
            ),
            (
                "up",
                "ebfaa4fe551ed763fb05c1d59e533cd26281a66965a29ebc704528011a07301b",
            ),
            (
                "right",
                "04aac19b15236b35578835c29c3d6e75ed979d8dd8281681777eb35497fbf703",
            ),
            (
                "left",
                "2fc9b12d3449fcb2ffb58e05a3ff1873d0553e846f02572d38b71ce89c057359",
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
                "20c386a33342e99c5eb9c93627429413ee5c271841459c8228bc2a3100d4d2c0",
            ),
            (
                "up",
                "a17360fa51fb8634d3d716e97c94d1d900501f50d48bf2e372722a9399aec9b7",
            ),
            (
                "right",
                "a686842c21feeb6a6527acb6e5fa7ad2db8506a799149e962ae3316896eb810d",
            ),
            (
                "left",
                "5e2caf060c8ea58382bea38fa35d604a73a4394402953e6cdf7a85768dd1a949",
            ),
        ],
    );
    assert_elk_svg(
        "outer: {inner: {\nn0: {n1; n2: {n4}; n3}\nn0 -> n0.n2.n4: e0\nn0 -> n0.n2.n4: e1\nn0.n2 -> n0.n3: e2\nn0.n3 -> n0.n2: e3\n}}\n",
        &[
            (
                "down",
                "4118e36f42f26145809ef04f6b95361c441fc93958b7d1b9872c5e2d4f68efee",
            ),
            (
                "up",
                "ba978ebd4b4064bbf6840e0cd491b183ab2b52ca918533849b3e8f7593c28c41",
            ),
            (
                "right",
                "2d25bee396b0d764acd4d4b8166263f30b7f0a324b38cb0a6d3d504e05d8f421",
            ),
            (
                "left",
                "4b3934a5baeb93ce1abe78a14f7036bf8b80a0802c8158aaab2d2b412e84a592",
            ),
        ],
    );
    assert_elk_svg(
        "outer: {\nn0: {n1; n2: {n4}; n3}\nn0.n2.n4 -> n0: e0\nn0.n2.n4 -> n0: e1\nn0.n2 -> n0.n3: e2\nn0.n3 -> n0.n2: e3\n}\n",
        &[
            (
                "down",
                "bef1726d38b6a05a0fb61643ced2801e36360917ef7cf86f9e089072f22da8bd",
            ),
            (
                "up",
                "0474c1cfaa0b89f8f21f659945b78f9a2db23d00df78b5b4ca6cc93a03a9d1c8",
            ),
            (
                "right",
                "9ec2d68e7a6751748d1946c2313f40b16ef514fb44580c8055a8bd3e4d155749",
            ),
            (
                "left",
                "879a7e7c6815139ff5748f4ec7a891b2332174973cd32c238868a8a7acf2a555",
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
                "96db48485bbd8d0cb41b517194237699b79d6637445a4e5140d218d419d4bca7",
            ),
            (
                "up",
                "31dcc39f7b6a1676df38d7089bc88e6dafc04c0782ccba7be0553d8716947517",
            ),
            (
                "right",
                "5ccff776f78f3cd815384716d08bcba6c9e5d2fc646640aa00a0acd53a814138",
            ),
            (
                "left",
                "be88745af0f7ade60b07b1786870cd4fd45ffddec5b62396f869878a9baf1572",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n1: {n3; n4}; n2}\nn0.n1.n3 -> n0.n2: e0\nn0 -> n0.n1.n3: e1\nn0 -> n0.n1.n3: e2\nn0.n1 -> n0.n2: e3\n",
        &[
            (
                "down",
                "b2b407a401754124c91a0615ee5dd624a2d2646ff3d27c8ce0f2d2cd3a4dd8a1",
            ),
            (
                "up",
                "0422c32ff80fdea684012078a642639fd336079c2bdf24fe18950dec42a9b063",
            ),
            (
                "right",
                "77224edd44988a7b5440b1766ce650c7ff4e40d7962a9c6489f73e6fe884c02c",
            ),
            (
                "left",
                "f207c5caf3594d52d064a516d0a235200367f5eb9a4e19f3599d38bfea6ca088",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n1: {n2; n4}; n3}\nn0.n1.n2 -> n0: e0\nn0.n3 -> n0.n1.n2: e1\nn0.n3 -> n0.n1.n2: e2\nn0.n3 -> n0.n1: e3\n",
        &[
            (
                "down",
                "4f697a1a3905d7918d1bd366cac6974c763079728fe85cb24547f4cebd17a206",
            ),
            (
                "up",
                "7c9b0f3ffca9cbd554088933f02af2a2384aeae1e5bbfbbb2bf4ca950809040d",
            ),
            (
                "right",
                "83ce6ffdd84696da8437ed45b2ef34f3e0e455fc1e48ae97fea370b34edb1520",
            ),
            (
                "left",
                "cb5958c1c3ee2a60eb569b329b35a6cd9ddc7dc54f7622fad0cdf1315b4f7a13",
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
                "a5a14c679894112e8e7e4da221d8bbd909847a24f2710d3e6937c72e94a43d40",
            ),
            (
                "up",
                "6383675bb2421028f0f48a76a9e761b3d248d6d6823154de81c606977f2d2ab5",
            ),
            (
                "right",
                "bff4c26919c379a668bd769b4c85d01ec8be0d0cd2e9b36d26f60a301fe6c871",
            ),
            (
                "left",
                "eec078f1b19b06866167b93c942b4f565317341db5c84cfa88349a8a1c544d54",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n1}\nn2: {n3}\nn4\nn0 -> n2.n3: request\nn2 -> n2: retry\nn4 -> n2.n3: response\nn2 -> n2: recover\n",
        &[
            (
                "down",
                "e7230cb0761bf775b224f0ae1d9ace49d5575f4f0e8026b4b46d3f46f37b6fa6",
            ),
            (
                "up",
                "c21779b9e1817c58b1b640ef7be364ec9e049db1ae4f1e81811e38223eea964c",
            ),
            (
                "right",
                "d062cd6878fe6f5f38816387a679cc0716c0f1c5c6827e154890bb9b49dc65dd",
            ),
            (
                "left",
                "5699645adbb4181beeb9a7257aaaa1a0f6ecdf86a69768de112742391ada87d9",
            ),
        ],
    );
    assert_elk_svg(
        "outer: {\n  n0: {n1}\n  n2: {n3}\n  n4\n  n0 -> n2.n3: e0\n  n2 -> n2: e1\n  n4 -> n2.n3: e2\n  n2 -> n2: e3\n}\n",
        &[
            (
                "down",
                "612e5b3c1d19e0c0a2df42e2d9d6407b8c658211bc3e1a8cccfe594906e49045",
            ),
            (
                "up",
                "cec87bbd5770450cfce0f1f7dd32ba0f13042d4eb917336acfeb59553bc6f0bd",
            ),
            (
                "right",
                "d81e20ecb4eb7a12dd2032a71aef2853395497d2defccb67e1ee04cc778547fe",
            ),
            (
                "left",
                "83d8118924e22f3eb284edd6899007aa49950d4eeefbd25441b1166bca7aa30d",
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
                "f3e47171da0ddbdf7b370775746fccdfbcabfbc28b023d61f38c6e58d580ecdb",
            ),
            (
                "up",
                "86b93da618f2612c58dd47e8a54cda900efbba18daade758836eaebc580080f7",
            ),
            (
                "right",
                "8814367cad9ca6056cb6c292b9161e6cc0b62094746c304359718a080df9f008",
            ),
            (
                "left",
                "4c1f2ab0f1e78d47d011e1f25172096d1ca4e3474aea1d892456ca351f2d934c",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n4}\nn1\nn2\nn3\nn1 -> n2\nn1 -> n0.n4\nn3 -> n2\nn3 -> n0.n4\n",
        &[
            (
                "down",
                "dc8a27e76230133d85b50fbebfea8a6a19dfa8cfc8551ac8d14414e25543c025",
            ),
            (
                "up",
                "657d16a666637785d138b0765efda93f7ed4d3c9ea2443b535e2cc8f981c9898",
            ),
            (
                "right",
                "f4524bb48d4b8f00cbd355a9fe5849569a1d63c9a4d3501e3ae3483cdf4837a2",
            ),
            (
                "left",
                "451f61f673c3daf715db6788f352d39f8b475a3ddb6aaaddcc423faece1142d7",
            ),
        ],
    );
    assert_elk_svg(
        "outer: {\nn0: {n4}\nn1\nn2\nn3\nn1 -> n2\nn1 -> n3\nn0.n4 -> n2\nn0.n4 -> n3\n}\n",
        &[
            (
                "down",
                "bc0403755fc166dcdca8651686836a779b8433a8826a7f4b9b969a6a1d2fa6e7",
            ),
            (
                "up",
                "81edd44ce003d594b03e08577b3cb97827cbaae38a32dfe63dc40c1fed421635",
            ),
            (
                "right",
                "420298ccf80317a78634c0986ac0a5aabd3c381e986a0927c5439cb18f8e188e",
            ),
            (
                "left",
                "6ac87588e44afac992c1b912b348fa64a4185f4fc9643fdad8fa0872f881068c",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n4: worker with a longer label}\nn1\nn2\nn3\nn1 -> n2\nn1 -> n3\nn0.n4 -> n2\nn0.n4 -> n3\n",
        &[
            (
                "down",
                "5573c1e94a3d0eb596c9b9960efd2dbecf3b90ac4884a4fdbdd95616d525e06e",
            ),
            (
                "up",
                "a0b6400ebc98f2e1693c85f92bca9965b772769d9dd07fb77cc30211872bbdf8",
            ),
            (
                "right",
                "fe2c151c630acee927c6da3c048b1cf088b09c44ff916f6190c83931b852ff0d",
            ),
            (
                "left",
                "9ebdd3a6698858a2d2f874de6c1f9ad31d7825a548a73aa60e838e1c6c41454a",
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
                "d5ae9f83434ad2544f3a93de0003f139628f9acec996fc667635828f47329fc3",
            ),
            (
                "up",
                "552975efca3783fa3c4c112a92d7f1d744758fc901b0a3f1396d8de5c0ec8a23",
            ),
            (
                "right",
                "4b230935e967ba656de002c313e76b4c8c069c3a4e51f04057436691d24e9e85",
            ),
            (
                "left",
                "6bcbac2e9e321b5eccc0fbe602f835f3c7f39c034a9c42187eae4e755a5055b8",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n1: {n2}; n3; n4}\nn0.n1 -> n0.n3\nn0.n1.n2 -> n0.n3\nn0.n1.n2 -> n0.n4\nn0.n3 -> n0.n1.n2\n",
        &[
            (
                "down",
                "fa01ea4771dd03abc2d13baaded2c0c8133cc2488b1a148a86c064cda38bc955",
            ),
            (
                "up",
                "5e0438cf9e26b76c62db0a3ea3b71cacabbfe252b1c607c1aba1c0a8735a77d0",
            ),
            (
                "right",
                "b3db5739f33435346a55fc5634eb11c09483ba8173a6f0e13839a1f083379a93",
            ),
            (
                "left",
                "a344e778847e92ed9d1ddc878b27bb0f9c4178c3aa750046315a72b3c958a88a",
            ),
        ],
    );
    assert_elk_svg(
        "outer: {\nn0: {n1: {n2}; n3; n4}\nn0.n1 -> n0.n3\nn0.n1.n2 -> n0.n3\nn0.n1.n2 -> n0.n4\nn0.n3 -> n0.n1\n}\n",
        &[
            (
                "down",
                "513b8afc91772eb1b3bfbc24bf6ccefb4afaf691272d1f2cc07a03d6c2483045",
            ),
            (
                "up",
                "518b0b8152bf0a27e144cbc0aa190fd877feb06e857170425a73484f6bbaf010",
            ),
            (
                "right",
                "f295a58130abb2c9558d598e7f8539f91e510fc90083cb80bdf41850429009a6",
            ),
            (
                "left",
                "746b2aac321d2983ee3194a97e49285bd4eff9f44fe010889820780d43c64e70",
            ),
        ],
    );
    assert_elk_svg(
        "n0: {n1: {n2: a longer label}; n3; n4}\nn0.n1 -> n0.n3\nn0.n1.n2 -> n0.n3\nn0.n1.n2 -> n0.n4\nn0.n3 -> n0.n1\n",
        &[
            (
                "down",
                "3e8a4081d4bc51e4800fe7eb39dff31cf3c1d2ef6d93821684ac0ab45e233cd0",
            ),
            (
                "up",
                "4520d6bfc6002c064df2a4507dc4387397221baeba1ef1c983ad0d3655f7d16a",
            ),
            (
                "right",
                "603b4401f561f15a0bd3f25bf2df7bb3edecabbf302ae52fd22eae26597c2c44",
            ),
            (
                "left",
                "df4a9b87666e011ffe5a7bc90ec52d372a481832d500fbaf046f7cd834ad5944",
            ),
        ],
    );
}
