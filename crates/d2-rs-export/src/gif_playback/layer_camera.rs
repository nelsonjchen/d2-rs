// SPDX-License-Identifier: MPL-2.0
//! d2cli/gif_layer_zoom.go and the linked holds in d2cli/raster.go.

use super::{GifLayerRoutes, PlaybackRaster, Segment};
use crate::gif_progress::{self, GifRasterMatte};
use crate::raster_camera::{Placement, project_portal};
use crate::{ExportError, GifBoard, RenderOptions, gif_fill_matte};
use d2_rs_render::target::TargetDiagram;
use d2_rs_render::{VideoLayerLeg, VideoLayerRoute};
use std::cell::RefCell;
use std::rc::Rc;

pub(super) struct Sample {
    leg: usize,
    progress: f64,
    route_progress: f64,
}

pub(super) fn samples(
    route: &VideoLayerRoute,
    movement_ms: i64,
    hold_ms: i64,
    delays: &[u16],
) -> Vec<Sample> {
    let route_ms = route.duration_ms(movement_ms);
    let start = hold_ms - route_ms;
    let mut elapsed = 0;
    let mut samples = Vec::new();
    for &delay in delays {
        if elapsed > start {
            let at = (elapsed - start) as f64;
            let route_progress = at / route_ms as f64;
            let (leg, progress) = if route.pullback {
                route.pullback_at(route_progress)
            } else {
                route.sample(movement_ms, at)
            };
            samples.push(Sample {
                leg,
                progress,
                route_progress,
            });
        }
        elapsed += i64::from(delay) * 10;
    }
    samples
}

type Board = Rc<(RefCell<GifBoard>, bool)>;

/// The two most recently visited scenes, shared by the measurement and paint passes.
#[derive(Default)]
pub(super) struct SceneCache {
    keys: [Option<usize>; 2],
    boards: [Option<Board>; 2],
}

impl SceneCache {
    pub(super) fn load(
        &mut self,
        index: usize,
        build: impl FnOnce() -> Result<(GifBoard, bool), ExportError>,
    ) -> Result<Board, ExportError> {
        if self.touch(index)
            && let Some(board) = &self.boards[0]
        {
            return Ok(Rc::clone(board));
        }
        let (board, animated) = build()?;
        let board = Rc::new((RefCell::new(board), animated));
        self.boards[0] = Some(Rc::clone(&board));
        Ok(board)
    }

    fn touch(&mut self, index: usize) -> bool {
        let key = Some(index);
        if self.keys[0] == key {
            return true;
        }
        self.keys.swap(0, 1);
        self.boards.swap(0, 1);
        if self.keys[0] == key {
            return true;
        }
        self.keys[0] = key;
        self.boards[0] = None;
        false
    }
}

pub(super) fn scene_build_count(
    timeline: &[Segment<'_>],
    exact_segments: &[Option<usize>],
    routes: Option<&GifLayerRoutes>,
) -> usize {
    let mut cache = SceneCache::default();
    let mut builds = 0;
    let mut visit = |index| builds += usize::from(!cache.touch(index));
    for i in 0..timeline.len() {
        visit(i);
    }
    for (i, segment) in timeline.iter().enumerate() {
        visit(i);
        let Some(route) = routes.and_then(|routes| routes.departures[segment.board].as_ref())
        else {
            continue;
        };
        let mut previous = None;
        for sample in &segment.zoom {
            if previous == Some(sample.leg) {
                continue;
            }
            let leg = &route.legs[sample.leg];
            if let Some(index) = exact_segments[leg.from] {
                visit(index);
            }
            if let Some(index) = exact_segments[leg.to] {
                visit(index);
            }
            previous = Some(sample.leg);
        }
    }
    builds
}

pub(super) fn render_samples(
    rasters: &mut Vec<PlaybackRaster>,
    segment: &Segment<'_>,
    routes: &GifLayerRoutes,
    boards: &[&TargetDiagram],
    exact_segments: &[Option<usize>],
    framing: &[Placement],
    size: [u16; 2],
    delays: &[u16],
    options: &RenderOptions,
    progress: bool,
    load_board: &mut impl FnMut(usize) -> Result<Board, ExportError>,
) -> Result<(), ExportError> {
    let route = routes.departures[segment.board]
        .as_ref()
        .expect("camera route");
    let index_of = |board: usize| {
        exact_segments[board]
            .ok_or_else(|| ExportError::Render("GIF layer route leaves the selected boards".into()))
    };
    let matte_for = |board: usize| gif_fill_matte(boards[board].root_fill(), options);
    let route_mattes = route.pullback.then(|| {
        (
            matte_for(segment.board),
            matte_for(route.legs.last().unwrap().to),
        )
    });
    let prefix = delays.len() - segment.zoom.len();
    let mut elapsed = delays[..prefix]
        .iter()
        .map(|&delay| i64::from(delay) * 10)
        .sum::<i64>();
    let mut active_leg = None;
    let size = size.map(u32::from);
    for (i, (sample, delay)) in segment.zoom.iter().zip(&delays[prefix..]).enumerate() {
        let leg = &route.legs[sample.leg];
        if active_leg
            .as_ref()
            .is_none_or(|(index, _, _)| *index != sample.leg)
        {
            active_leg = Some((
                sample.leg,
                load_board(index_of(leg.from)?)?,
                load_board(index_of(leg.to)?)?,
            ));
        }
        let (_, from, to) = active_leg.as_ref().unwrap();
        let (parent, child, parent_index, child_index) = if leg.inward {
            (from, to, index_of(leg.from)?, index_of(leg.to)?)
        } else {
            (to, from, index_of(leg.to)?, index_of(leg.from)?)
        };
        let portal = projected_portal(leg, framing[parent_index]);
        let canvas = (i64::from(size[0]), i64::from(size[1]));
        let (parent_pose, child_pose) = if route.pullback {
            let neighbor = |index: usize| {
                route
                    .legs
                    .get(index)
                    .map(|leg| index_of(leg.to).map(|index| projected_portal(leg, framing[index])))
                    .transpose()
            };
            let previous = if sample.leg > 0 {
                neighbor(sample.leg - 1)?
            } else {
                None
            };
            let next = neighbor(sample.leg + 1)?;
            d2_rs_render::video_pullback_poses(canvas, previous, portal, next, sample.progress)
        } else {
            d2_rs_render::video_zoom_poses(portal, leg.inward, canvas, sample.progress)
        };
        let matte = match route_mattes {
            Some((from, to)) => blend_matte(from, to, sample.route_progress),
            None if progress => {
                blend_matte(matte_for(leg.from), matte_for(leg.to), sample.progress)
            }
            None => GifRasterMatte {
                board: [255; 4],
                footer: [255; 4],
            },
        };
        let time = if sample.leg != 0 {
            0
        } else {
            segment.frame.elapsed_ms * 1_000_000
                + if segment.icon_clock {
                    elapsed * 1_000_000
                } else {
                    crate::gif_animation_frame_time_ns(prefix + i)?
                }
        };
        let mut rgba = vec![0; size[0] as usize * size[1] as usize * 4];
        for pixel in rgba.chunks_exact_mut(4) {
            pixel.copy_from_slice(&matte.board);
        }
        let paint = |rgba: &mut [u8], board: &Board, index, pose, time| {
            board
                .0
                .borrow_mut()
                .paint_camera_layer(rgba, size, framing[index], pose, time)
                .map_err(|error| {
                    ExportError::Render(format!("GIF frame {}: layer zoom: {error}", prefix + i))
                })
        };
        paint(
            &mut rgba,
            parent,
            parent_index,
            parent_pose,
            if leg.inward { time } else { 0 },
        )?;
        paint(
            &mut rgba,
            child,
            child_index,
            child_pose,
            if leg.inward { 0 } else { time },
        )?;
        rasters.push(PlaybackRaster::new(size, rgba, progress, Some(matte)));
        elapsed += i64::from(*delay) * 10;
    }
    Ok(())
}

fn projected_portal(leg: &VideoLayerLeg, placement: Placement) -> (i64, i64, i64, i64) {
    project_portal(
        (
            leg.portal_x,
            leg.portal_y,
            leg.portal_width,
            leg.portal_height,
        ),
        placement,
    )
}

fn blend_matte(from: GifRasterMatte, to: GifRasterMatte, progress: f64) -> GifRasterMatte {
    let blend = |from: [u8; 4], to: [u8; 4]| {
        let [r, g, b] =
            gif_progress::blend([from[0], from[1], from[2]], [to[0], to[1], to[2]], progress);
        [r, g, b, 255]
    };
    GifRasterMatte {
        board: blend(from.board, to.board),
        footer: blend(from.footer, to.footer),
    }
}
