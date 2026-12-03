// SPDX-License-Identifier: MPL-2.0
//! Vector camera rendering shared by GIF and video (d2cli/gif_layer_zoom.go).

use d2_rs_raster::{FrameOptions, RenderError, SceneDocument};
use d2_rs_render::VideoCameraPose;
use d2_rs_scene::{Box as ViewBox, Filter, Node, ViewportAlign, ViewportFit};

#[derive(Clone, Copy)]
pub struct Geometry {
    view_box: ViewBox,
    size: [f64; 2],
    align: ViewportAlign,
}

#[derive(Clone, Copy)]
pub struct Placement {
    scale: f64,
    x: f64,
    y: f64,
}

impl Geometry {
    pub fn new(document: &SceneDocument, size: [f64; 2]) -> Self {
        Self {
            view_box: document.view_box,
            size,
            align: document.viewport_align,
        }
    }

    pub fn placement(self, [mut x, mut y]: [f64; 2]) -> Placement {
        let view = self.view_box;
        let [width, height] = self.size;
        let scale = (width / view.width).min(height / view.height);
        if self.align == ViewportAlign::X_MID_Y_MID {
            x += (width - view.width * scale) / 2.0;
            y += (height - view.height * scale) / 2.0;
        }
        Placement {
            scale,
            x: x - view.x * scale,
            y: y - view.y * scale,
        }
    }
}

pub fn project_portal(portal: (i64, i64, i64, i64), placement: Placement) -> (i64, i64, i64, i64) {
    let x = (portal.0 as f64 * placement.scale + placement.x).round() as i64;
    let y = (portal.1 as f64 * placement.scale + placement.y).round() as i64;
    let width = (portal.2 as f64 * placement.scale).round() as i64;
    let height = (portal.3 as f64 * placement.scale).round() as i64;
    (x, y, width.max(1), height.max(1))
}

/// Render a camera pose without rebuilding the scene or changing its rest view.
pub fn paint_layer(
    canvas: &mut [u8],
    size: [u32; 2],
    document: &mut SceneDocument,
    options: &FrameOptions,
    placement: Placement,
    pose: VideoCameraPose,
    time_ns: i64,
) -> Result<(), RenderError> {
    let opacity = (pose.opacity * 255.0).round() as u8;
    if opacity == 0 {
        return Ok(());
    }
    let scale = pose.scale * placement.scale;
    if !scale.is_finite() || scale == 0.0 {
        return Ok(());
    }
    let [width, height] = size.map(f64::from);
    let saved_view = (
        document.view_box,
        document.logical_width,
        document.logical_height,
        document.viewport_fit,
    );
    document.logical_width = width;
    document.logical_height = height;
    document.view_box = ViewBox {
        x: -(pose.scale * placement.x + pose.dx) / scale,
        y: -(pose.scale * placement.y + pose.dy) / scale,
        width: width / scale,
        height: height / scale,
    };
    document.viewport_fit = ViewportFit::STRETCH;
    let mut wrapped = false;
    if pose.blur > 0.0
        && let Some(child) = document.root.take()
    {
        let sigma = pose.blur / scale;
        let mut wrapper = Node::new(None);
        wrapper.children = Some(vec![*child]);
        wrapper.filters = Some(vec![Filter::GaussianBlur {
            linear_rgb: false,
            sigma_x: sigma,
            sigma_y: sigma,
        }]);
        document.root = Some(std::boxed::Box::new(wrapper));
        wrapped = true;
    }
    let mut frame = options.clone();
    frame.scale = 1.0;
    frame.time = time_ns;
    frame.background = None;
    let image = d2_rs_raster::render(document, &frame);
    if wrapped {
        let mut wrapper = document.root.take().expect("camera blur wrapper");
        let child = wrapper
            .children
            .take()
            .expect("camera blur child")
            .pop()
            .unwrap();
        document.root = Some(std::boxed::Box::new(child));
    }
    (
        document.view_box,
        document.logical_width,
        document.logical_height,
        document.viewport_fit,
    ) = saved_view;
    composite_layer(canvas, size[0], &image?, opacity);
    Ok(())
}

fn composite_layer(dst: &mut [u8], dst_w: u32, src: &d2_rs_raster::NrgbaImage, opacity: u8) {
    if opacity == 0 || dst_w == 0 {
        return;
    }
    const FULL: u32 = 0xffff;
    let mask = u32::from(opacity) * 0x101;
    let width = src.width().min(dst_w as usize);
    let height = src.height().min(dst.len() / (dst_w as usize * 4));
    for y in 0..height {
        for x in 0..width {
            let src_at = y * src.stride + x * 4;
            let dst_at = (y * dst_w as usize + x) * 4;
            if src_at + 4 > src.pix.len() || dst_at + 4 > dst.len() {
                break;
            }
            let s = &src.pix[src_at..src_at + 4];
            if s[3] == 0 {
                continue;
            }
            if s[3] == 255 && opacity == 255 {
                dst[dst_at..dst_at + 4].copy_from_slice(s);
                continue;
            }
            let alpha = u32::from(s[3]) * 0x101;
            let inverse = (FULL - alpha * mask / FULL) * 0x101;
            for channel in 0..3 {
                let premultiplied = u32::from(s[channel]) * alpha / 0xff;
                dst[dst_at + channel] =
                    (((u32::from(dst[dst_at + channel]) * inverse + premultiplied * mask) / FULL)
                        >> 8) as u8;
            }
            dst[dst_at + 3] =
                (((u32::from(dst[dst_at + 3]) * inverse + alpha * mask) / FULL) >> 8) as u8;
        }
    }
}
