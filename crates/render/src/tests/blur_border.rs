#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

use super::reduced_blur::{Rgb, Scene, blur};
use super::*;

const NEAR: f32 = 2.0;

fn bar(size: RenderSize, left: f32, right: f32) -> Vec<u8> {
    let height = size.height as f32;
    (0..size.width * size.height)
        .flat_map(|index| {
            let x = (index % size.width) as f32;
            let covered = (x + 1.0).min(right * height) - x.max(left * height);
            let value = (30.0 + 225.0 * covered.clamp(0.0, 1.0)).round() as u8;
            [value, value, value, 255]
        })
        .collect()
}

fn middle_row(size: RenderSize, pixels: &[Rgb]) -> Vec<f32> {
    let row = size.width as usize;
    pixels[row * (size.height / 2) as usize..][..row]
        .iter()
        .map(|texel| texel[0] * 255.0)
        .collect()
}

#[test]
fn a_blur_looks_the_same_near_the_border_at_every_output_size() {
    let _lock = gpu_test_lock();
    let mut scenes = [540, 1080, 2160].map(|side| Scene::new(side, side));
    for (what, left, right) in [
        ("a bar at the border", 0.0, 0.03),
        ("a bar near the border", 0.02, 0.06),
        ("half of the picture from near the border", 0.05, 0.9),
        ("a bar away from the border", 0.8, 0.84),
    ] {
        for scene in &mut scenes {
            scene.show(&bar(scene.size, left, right));
        }
        for radius in [0.02, 0.05, 0.1] {
            let rows = scenes.each_ref().map(|scene| {
                let sigma = radius / 2.0 * scene.size.height as f32;
                scene
                    .drawn(|graph, source| blur(graph, source, sigma))
                    .into_iter()
                    .map(|(renderer, pixels)| (renderer, middle_row(scene.size, &pixels)))
                    .collect::<Vec<_>>()
            });
            for pair in rows.windows(2) {
                for ((renderer, small), (_, large)) in pair[0].iter().zip(&pair[1]) {
                    let (at, apart) = small
                        .iter()
                        .zip(large.as_chunks::<2>().0)
                        .map(|(small, [left, right])| (small - f32::midpoint(*left, *right)).abs())
                        .enumerate()
                        .max_by(|a, b| a.1.total_cmp(&b.1))
                        .expect("pixels");
                    assert!(
                        apart <= NEAR,
                        "{what}, radius {radius}, {} and {} pixels wide, on the {renderer}: \
                         {apart:.1} steps at {at}",
                        small.len(),
                        large.len(),
                    );
                }
            }
        }
    }
}
