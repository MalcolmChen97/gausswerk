//! Splats whose SH takes several buffers look and answer as they do with
//! one.

use gw_core::attributes::{Attribute, AttributeFilter, HistogramRequest, OPEN, References, Rule};
use gw_core::{Document, SelectionMode, ShaderColors, ShaderFilter, ShaderValues};

use super::drawing::{Previews, TEST_FORMAT, render_image};
use super::*;
use crate::LayerParams;
use crate::attributes::tests::random_doc;
use crate::selection::SelectionRequest;

/// What everything that reads the SH makes of a cloud.
#[derive(PartialEq)]
struct Answers {
    /// Drawn as it is, and in a plugin's colors.
    images: [Vec<u8>; 2],
    /// An attribute filter's hits, and a plugin's filter's.
    hits: [Vec<u32>; 2],
    /// A plugin's value per splat, as bits: some are NaN.
    values: Vec<u32>,
    histograms: String,
}

/// A renderer, and a cloud it holds.
struct Drawn {
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: SplatRenderer,
    splats: GpuSplats,
}

impl Drawn {
    fn new(cloud: &SplatCloud, sh_part_bytes: Option<u64>) -> Option<Self> {
        let (device, queue) = device()?;
        let mut renderer = SplatRenderer::new(&device, TEST_FORMAT);
        if let Some(bytes) = sh_part_bytes {
            renderer.limit_sh_parts(bytes);
        }
        let splats = renderer.upload(&device, &queue, cloud).unwrap();
        let mut drawn = Self {
            device,
            queue,
            renderer,
            splats,
        };
        drawn.write_states(0..cloud.len());
        Some(drawn)
    }

    fn write_states(&mut self, range: std::ops::Range<usize>) {
        let n = self.splats.len();
        let (states, layers) = (vec![SplatState::default(); n], vec![0; n]);
        self.splats
            .write_state(&self.queue, &states, &layers, &[range]);
    }

    /// Grows the buffers to `cloud`, whose first splats are there.
    fn grow(&mut self, cloud: &SplatCloud) {
        let old = self.splats.len();
        let again = self
            .renderer
            .resize(&self.device, &self.queue, &mut self.splats, cloud);
        assert!(!again.unwrap(), "uploaded again");
        self.splats
            .write_splats(&self.queue, cloud, &[old..cloud.len()]);
        self.write_states(old..cloud.len());
    }

    fn image(&mut self, previews: Previews<'_>) -> Vec<u8> {
        render_image(
            &self.device,
            &self.queue,
            &self.renderer,
            &mut self.splats,
            LayerParams::default(),
            previews,
        )
    }

    fn hits(&mut self, shape: SelectionShape) -> Vec<u32> {
        let request = SelectionRequest {
            shape,
            whole_gaussian: false,
            depth: gw_core::DepthLimit::Off,
            begin: true,
            finish: true,
            live: false,
            layer: None,
            falloff: None,
        };
        self.image(Previews {
            stroke: Some((request, SelectionMode::Set)),
            ..Default::default()
        });
        // The next frame starts reading the hits back.
        self.image(Previews::default());
        loop {
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
            if let Some(hits) = self.splats.poll_selection(&self.device) {
                return hits;
            }
        }
    }

    fn answers(&mut self) -> Answers {
        let plain = Previews {
            sh_degree: 1,
            ..Default::default()
        };
        let colored = Previews {
            colors: Some(ShaderColors {
                source:
                    "fn color(i: u32) -> vec4<f32> { return vec4<f32>(splat_color(i).bgr, 0.8); }"
                        .into(),
                params: Vec::new(),
            }),
            ..Default::default()
        };
        let images = [self.image(plain), self.image(colored)];

        let rules = vec![
            Rule::new(Attribute::Red, 0.3, OPEN),
            Rule::new(Attribute::ViewDependence, 0.05, OPEN),
        ];
        let references = References::default();
        let by_attributes = AttributeFilter { rules, references };
        let by_shader = ShaderFilter {
            source: "fn keep(i: u32) -> bool { return splat_color(i).g > 0.6; }".into(),
            params: Vec::new(),
        };
        let hits = [
            self.hits(SelectionShape::Attributes(by_attributes.into())),
            self.hits(SelectionShape::Shader(by_shader.into())),
        ];

        let values = ShaderValues {
            source: "fn value(i: u32) -> f32 { return splat_color(i).b; }".into(),
            params: Vec::new(),
        };
        let request = HistogramRequest::new(References::default(), 1);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let (renderer, splats) = (&self.renderer, &mut self.splats);
        assert!(renderer.values(&self.device, &self.queue, &mut encoder, splats, &values));
        renderer.histograms(&self.queue, &mut encoder, splats, &request, None);
        self.queue.submit([encoder.finish()]);
        self.image(Previews::default());
        let (mut values, mut histograms) = (None, None);
        while values.is_none() || histograms.is_none() {
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
            values = values.or_else(|| self.splats.poll_values(&self.device));
            histograms = histograms.or_else(|| self.splats.poll_histograms(&self.device));
        }
        Answers {
            images,
            hits,
            values: values
                .unwrap()
                .unwrap()
                .into_iter()
                .map(f32::to_bits)
                .collect(),
            histograms: format!("{:?}", histograms.unwrap().histograms),
        }
    }
}

/// `parted` answers as `whole` does, and says something.
fn assert_same(whole: &mut Drawn, parted: &mut Drawn, when: &str) -> Answers {
    let (a, b) = (whole.answers(), parted.answers());
    for k in 0..2 {
        assert!(a.images[k].iter().any(|&v| v > 0), "{when}: image {k}");
        assert!(a.images[k] == b.images[k], "{when}: image {k} differs");
        let hits: u32 = a.hits[k].iter().map(|w| w.count_ones()).sum();
        assert!(hits > 100, "{when}: hits {k} are too few to tell: {hits}");
        assert!(a.hits[k] == b.hits[k], "{when}: hits {k} differ");
    }
    assert!(a.images[0] != a.images[1], "{when}: the plugin's colors");
    assert!(a.values == b.values, "{when}: values differ");
    assert_eq!(a.histograms, b.histograms, "{when}");
    a
}

#[test]
fn sh_in_parts_looks_and_answers_as_in_one() {
    let few: Document = random_doc(1500);
    // The same splats, and more after them.
    let more = random_doc(2600);
    // 24 bytes a splat at SH degree 1: 768 splats a part.
    let bytes = 24 * 800;
    let Some(mut whole) = Drawn::new(few.splats(), None) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut parted = Drawn::new(few.splats(), Some(bytes)).unwrap();
    let parts = |drawn: &Drawn| drawn.splats.sh.parts().len();
    assert_eq!((parts(&whole), parts(&parted)), (1, 2));
    let first = assert_same(&mut whole, &mut parted, "uploaded");

    whole.grow(more.splats());
    parted.grow(more.splats());
    assert_eq!((parts(&whole), parts(&parted)), (1, 5));
    let grown = assert_same(&mut whole, &mut parted, "grown");
    assert!(first.values != grown.values);

    // Edited across parts.
    let mut cloud = more.splats().clone();
    let edited = 700..1600;
    for i in edited.clone() {
        cloud.sh_dc[i] = [1.0, -0.5, 0.2];
        cloud.sh_rest.row_mut(i).fill(0.1);
    }
    for drawn in [&mut whole, &mut parted] {
        drawn
            .splats
            .write_splats(&drawn.queue, &cloud, std::slice::from_ref(&edited));
    }
    let changed = assert_same(&mut whole, &mut parted, "edited");
    assert!(grown.values != changed.values);
}
