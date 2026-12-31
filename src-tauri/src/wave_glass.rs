//! Native 5th-Dimension Colorless Spacetime Refraction Engine (macOS).
//!
//! Renders Vox's voice presence as a pure, 100% colorless, zero-droplet
//! dimensional light-refraction wave directly inside macOS WindowServer via
//! `CABackdropLayer` + hardware GPU `CAMeshTransform` (`128 × 32` float64 grid).
//!
//! Optical & engineering principles (Apple / Raycast / Linear craft):
//! - Zero color, zero tint, zero frost, zero water-drop meniscus rim:
//!   `CABackdropLayer` runs with `scale = 1.0`, `contentsScale = backingScale`,
//!   `windowServerAware = true`, and `filters = nil`, warped solely by a smooth
//!   64-bit floating-point spacetime metric field (`CAMeshTransform`).
//! - Seamless edge integration: the `CABackdropLayer` is hosted inside a parent
//!   wrapper `CALayer` with `allowsGroupBlending = false` and a radial
//!   `CAGradientLayer` mask, while the displacement field smoothly vanishes to
//!   exact `(0.0, 0.0)` before every boundary — guaranteeing zero rectangular
//!   border seams on dark, light, or photographic desktop backgrounds.
//! - Five distinct dimensional refraction styles (`lensing`, `rift`, `echelon`,
//!   `tesseract`, `torsion`), all sharing genuine horizontal opening
//!   (`center -> edges`) and closing (`edges -> center` to flat undistorted
//!   space) animations driven by real 3-band voice harmonics (`low`, `mid`, `high`).
//! - 0.0% CPU / GPU / WindowServer cost at rest: the animator thread parks on
//!   a `Condvar` and the native view is `hidden = true`, `alphaValue = 0.0`.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager, WebviewWindow};

use crate::ENV_W;

/// Logical dimensions (points) of the native dimensional refraction field,
/// bottom-centered inside the fixed transparent `ENV_W × ENV_H` envelope.
pub const WAVE_W: f64 = 480.0;
pub const WAVE_H: f64 = 152.0;

/// GPU mesh grid resolution (128 × 32 quads = 4,096 faces, 4,257 vertices).
pub const MESH_COLS: usize = 128;
pub const MESH_ROWS: usize = 32;
const MESH_ASPECT: f64 = WAVE_W / WAVE_H;
const ECHELON_BANDS: usize = 19;

/// CoreAnimation `CAMeshVertex` (64-bit macOS ABI: 40 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshVertex {
    pub from_x: f64,
    pub from_y: f64,
    pub to_x: f64,
    pub to_y: f64,
    pub to_z: f64,
}

/// CoreAnimation `CAMeshFace` (64-bit macOS ABI: 32 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshFace {
    pub indices: [u32; 4],
    pub w: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<MeshVertex>() == 40);
const _: () = assert!(std::mem::size_of::<MeshFace>() == 32);

/// Five distinct non-droplet, strictly colorless dimensional refraction styles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DimensionalStyle {
    /// Relativistic Einstein gravitational lensing around invisible 5D wave horizons.
    Lensing,
    /// Horizontal spacetime fault line with opposite Kerr frame-dragging above vs. below.
    Rift,
    /// 19 discrete flat-phase vertical optical lamellae (Braun / Linear precision).
    Echelon,
    /// Fine vertical 5D worldline shear filaments vibrating across a horizontal wave.
    Tesseract,
    /// Divergence-free curl field (pure area-preserving rotational ripple, zero lens bulge).
    Torsion,
}

impl DimensionalStyle {
    pub fn from_name(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "lensing" | "gravitational" | "einstein" => Some(Self::Lensing),
            "rift" | "singularity" => Some(Self::Rift),
            "echelon" | "lamellae" => Some(Self::Echelon),
            "tesseract" | "strings" => Some(Self::Tesseract),
            "torsion" | "curl" => Some(Self::Torsion),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lensing => "lensing",
            Self::Rift => "rift",
            Self::Echelon => "echelon",
            Self::Tesseract => "tesseract",
            Self::Torsion => "torsion",
        }
    }

    pub fn default_from_env() -> Self {
        std::env::var("VOX_WAVE_STYLE")
            .ok()
            .and_then(|s| Self::from_name(&s))
            .unwrap_or(Self::Lensing)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaveMode {
    Rest,
    Active,
    Listening,
    Thinking,
    Speaking,
    Announcing,
    Boot,
    Dictating,
}

impl WaveMode {
    pub fn from_state(s: &str) -> Self {
        match s {
            "active" => Self::Active,
            "listening" => Self::Listening,
            "thinking" | "dictation-processing" => Self::Thinking,
            "speaking" => Self::Speaking,
            "announcing" => Self::Announcing,
            "boot" => Self::Boot,
            "dictating" => Self::Dictating,
            _ => Self::Rest,
        }
    }

    pub fn is_open(self) -> bool {
        !matches!(self, Self::Rest)
    }

    pub fn target_presence(self) -> f64 {
        match self {
            Self::Rest => 0.0,
            Self::Active => 0.52,
            Self::Thinking => 0.70,
            Self::Listening | Self::Dictating => 0.88,
            Self::Announcing => 0.96,
            Self::Speaking | Self::Boot => 1.00,
        }
    }

    pub fn base_energy(self) -> f64 {
        match self {
            Self::Rest => 0.0,
            Self::Active => 0.16,
            Self::Thinking => 0.30,
            Self::Listening | Self::Dictating => 0.24,
            Self::Speaking | Self::Announcing | Self::Boot => 0.34,
        }
    }

    pub fn tempo(self) -> f64 {
        match self {
            Self::Rest => 0.0,
            Self::Active => 0.72,
            Self::Thinking => 0.86,
            Self::Listening | Self::Dictating => 1.10,
            Self::Announcing => 1.02,
            Self::Speaking | Self::Boot => 1.08,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct WaveControl {
    mode: WaveMode,
    style: DimensionalStyle,
    panels_open: bool,
    want_open: bool,
    close_grace_until: Option<Instant>,
    live_rms: Option<f64>,
    live_low: f64,
    live_mid: f64,
    live_high: f64,
    live_at: Option<Instant>,
}

impl Default for WaveControl {
    fn default() -> Self {
        Self {
            mode: WaveMode::Rest,
            style: DimensionalStyle::default_from_env(),
            panels_open: false,
            want_open: false,
            close_grace_until: None,
            live_rms: None,
            live_low: 0.0,
            live_mid: 0.0,
            live_high: 0.0,
            live_at: None,
        }
    }
}

/// Complete computed mesh frame for WindowServer presentation.
#[derive(Clone, Debug)]
pub struct MeshFrame {
    pub vertices: Vec<MeshVertex>,
    pub alpha: f64,
    pub max_displacement: f64,
}

/// Signed smoothstep supporting both ascending (`e0 < e1`) and descending
/// (`e0 > e1`) threshold edges.
#[inline]
fn smoothstep(e0: f64, e1: f64, x: f64) -> f64 {
    let denom = e1 - e0;
    if denom.abs() < 1e-9 {
        return 0.0;
    }
    let t = ((x - e0) / denom).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Constant quad topology shared by every `MESH_COLS × MESH_ROWS` mesh frame.
pub fn static_mesh_faces() -> &'static [MeshFace] {
    static FACES: OnceLock<Vec<MeshFace>> = OnceLock::new();
    FACES.get_or_init(|| {
        let mut faces = Vec::with_capacity(MESH_COLS * MESH_ROWS);
        let stride = (MESH_COLS + 1) as u32;
        for j in 0..MESH_ROWS {
            for i in 0..MESH_COLS {
                let i0 = (j as u32) * stride + (i as u32);
                faces.push(MeshFace {
                    indices: [i0, i0 + 1, i0 + stride + 1, i0 + stride],
                    w: [0.0; 4],
                });
            }
        }
        faces
    })
}

/// Pure, deterministic 5D spacetime displacement mesh builder.
///
/// Maps every screen grid vertex `(u, v)` in `[0, 1]^2` to a displaced
/// backdrop sample `(u + du, v + dv)` with exact zero displacement along the
/// outer perimeter so WindowServer compositing is 100% seamless.
#[allow(clippy::too_many_arguments)]
pub fn build_dimensional_mesh(
    style: DimensionalStyle,
    open: f64,
    closing: bool,
    presence: f64,
    energy: f64,
    low: f64,
    mid: f64,
    high: f64,
    phase: f64,
    mode: WaveMode,
) -> Option<MeshFrame> {
    let open = open.clamp(0.0, 1.0);
    let presence = presence.clamp(0.0, 1.0);
    if open <= 0.002 || presence <= 0.002 {
        return None;
    }

    let energy = energy.clamp(0.0, 1.0);
    let low = low.clamp(0.0, 1.0);
    let mid = mid.clamp(0.0, 1.0);
    let high = high.clamp(0.0, 1.0);

    // Genuine horizontal unfurling: opens outward from center (0 -> 1) and
    // collapses outer wings inward first on close (1 -> 0).
    let open_ease = if closing {
        open.powf(0.76)
    } else {
        1.0 - (1.0 - open).powf(2.45)
    };
    let span_scale = (0.48 + 0.52 * presence) * (0.10 + 0.90 * open_ease);
    let strength = smoothstep(0.02, 0.42, open) * presence.sqrt() * (0.42 + 0.58 * energy);
    let delay_scale = if closing { 0.48 } else { 0.44 };
    let window_span = 1.0 - delay_scale;
    let pi = std::f64::consts::PI;

    // Precompute per-band acoustic heights when rendering Architectural Echelon.
    let mut band_heights = [0.0f64; ECHELON_BANDS];
    if style == DimensionalStyle::Echelon {
        for (b, h_out) in band_heights.iter_mut().enumerate() {
            let bu = (b as f64) / ((ECHELON_BANDS - 1) as f64) * 2.0 - 1.0;
            let abu = bu.abs();
            let bell = (1.0 - bu * bu).max(0.0).powf(1.12) * (-bu * bu * 0.35).exp();
            let vocal = low * (-bu * bu * 3.4).exp()
                + mid * (-((abu - 0.42).powi(2)) * 8.0).exp() * 0.95
                + high * (-((abu - 0.72).powi(2)) * 10.5).exp() * 0.85;
            let wave_mod = 0.34
                + 0.42 * (0.5 + 0.5 * (bu * 3.8 * pi - phase * 1.15).cos())
                + 0.24 * (0.5 + 0.5 * (bu * 7.2 * pi + phase * 1.65).sin());
            *h_out = (0.14 + (0.64 * wave_mod + 0.26 * vocal) * bell).clamp(0.10, 0.96);
        }
    }

    // Dynamic 5-node relativistic mass distribution for Gravitational Lensing.
    let lensing_nodes: [(f64, f64, f64, f64); 5] = if style == DimensionalStyle::Lensing {
        if mode == WaveMode::Thinking {
            let drift = (phase * 0.65).sin() * 0.32;
            [
                (-0.52 + drift * 0.5, 0.02 * (phase * 0.8).sin(), 0.0085, 0.21),
                (-0.24 + drift * 0.8, -0.04 * (phase * 1.0).cos(), 0.0145, 0.23),
                (drift, 0.03 * (phase * 0.9).sin(), 0.0235, 0.26),
                (0.24 + drift * 0.8, -0.03 * (phase * 1.1).sin(), 0.0145, 0.23),
                (0.52 + drift * 0.5, 0.02 * (phase * 0.7).cos(), 0.0085, 0.21),
            ]
        } else {
            let s1 = (phase * 1.05).sin();
            let s2 = (phase * 1.45 + 1.1).sin();
            let s3 = (phase * 1.85 + 2.3).sin();
            [
                (-0.56 * span_scale, 0.04 * s3, (0.009 + 0.008 * high), 0.20),
                (-0.28 * span_scale, -0.06 * s2, (0.014 + 0.011 * mid), 0.23),
                (0.03 * s1, 0.05 * s1, (0.019 + 0.015 * low), 0.26),
                (0.28 * span_scale, -0.05 * s2, (0.014 + 0.011 * mid), 0.23),
                (0.56 * span_scale, 0.04 * s3, (0.009 + 0.008 * high), 0.20),
            ]
        }
    } else {
        [(0.0, 0.0, 0.0, 0.25); 5]
    };

    let vert_count = (MESH_COLS + 1) * (MESH_ROWS + 1);
    let mut vertices = Vec::with_capacity(vert_count);
    let mut max_displacement = 0.0f64;

    for j in 0..=MESH_ROWS {
        let v = (j as f64) / (MESH_ROWS as f64);
        let ny = v * 2.0 - 1.0;
        let any = ny.abs();
        let safe_y = smoothstep(1.0, 0.74, any);

        for i in 0..=MESH_COLS {
            let u = (i as f64) / (MESH_COLS as f64);
            let nx = u * 2.0 - 1.0;
            let anx = nx.abs();
            let safe = smoothstep(1.0, 0.84, anx) * safe_y;

            let (du, dv) = if safe <= 1e-6 || anx >= span_scale {
                (0.0, 0.0)
            } else {
                // Local coordinate inside the currently unfurled horizontal span.
                let sx = (nx / span_scale.max(0.05)).clamp(-1.0, 1.0);
                let asx = sx.abs();
                let delay = asx * delay_scale;
                let local_open = smoothstep(delay, delay + window_span, open);

                if local_open <= 1e-6 {
                    (0.0, 0.0)
                } else {
                    let band_drive = low * (-sx * sx * 3.4).exp()
                        + mid * (-((asx - 0.42).powi(2)) * 8.0).exp() * 0.95
                        + high * (-((asx - 0.72).powi(2)) * 10.5).exp() * 0.85;
                    let voice_gain = (0.72 + 0.56 * band_drive) * local_open * strength;

                    match style {
                        DimensionalStyle::Lensing => {
                            let env_x = (1.0 - sx * sx).max(0.0).powf(1.32) * (-sx * sx * 0.25).exp();
                            let mut acc_u = 0.0;
                            let mut acc_v = 0.0;
                            for (cx, cy, mass, r0) in lensing_nodes {
                                let dx = (nx - cx) * MESH_ASPECT;
                                let dy = ny - cy;
                                let r2 = dx * dx + dy * dy;
                                // Regularized relativistic Einstein deflection:
                                // alpha(r) = -M * r / (r^2 + r0^2), fold-free & zero rim.
                                let inv = mass / (r2 + r0 * r0);
                                acc_u += -(dx / MESH_ASPECT) * inv * 0.95;
                                acc_v += -dy * inv * 1.48;
                            }
                            let ripple = (sx * 3.0 * pi - phase * 1.15).sin()
                                * (0.022 + 0.014 * band_drive)
                                * (-ny * ny * 5.2).exp()
                                * env_x;
                            let fade = (-ny * ny * 2.2).exp() * env_x * safe * local_open * strength;
                            ((acc_u + ripple * 0.35) * fade, (acc_v + ripple) * fade)
                        }

                        DimensionalStyle::Rift => {
                            let env_x = (1.0 - sx * sx).max(0.0).powf(1.28) * (-sx * sx * 0.22).exp();
                            let y0 = if mode == WaveMode::Thinking {
                                let p = (-((sx - (phase * 0.7).sin() * 0.45) / 0.34).powi(2)).exp();
                                0.16 * p * (sx * 2.2 * pi - phase * 0.9).sin() * env_x
                            } else {
                                (0.17 * (sx * 2.5 * pi - phase * 1.05).sin()
                                    + 0.07 * (sx * 5.3 * pi + phase * 1.55).sin() * (0.5 + 0.5 * high))
                                    * env_x
                            };
                            let d = ny - y0;
                            let sigma = 0.14 + 0.12 * env_x;
                            let near = (-(d * d) / (sigma * sigma)).exp() * env_x * safe * voice_gain;

                            let dv = -(d / (d * d + 0.008).sqrt()) * 0.215 * near;
                            let du = (d / 0.046).tanh()
                                * (0.074 + 0.028 * (sx * 3.4 * pi - phase * 0.9).cos())
                                * near;
                            (du, dv)
                        }

                        DimensionalStyle::Echelon => {
                            let span_u = (sx / 0.86) * 0.5 + 0.5;
                            if span_u <= 0.0 || span_u >= 1.0 {
                                (0.0, 0.0)
                            } else {
                                let f_idx = span_u * (ECHELON_BANDS as f64);
                                let b_idx = (f_idx as usize).min(ECHELON_BANDS - 1);
                                let cell = f_idx - f_idx.floor();
                                let col_mask =
                                    smoothstep(0.05, 0.19, cell) * smoothstep(0.95, 0.81, cell);
                                let h = band_heights[b_idx];
                                let y_mask = (-(any / (h * 0.70).max(0.09)).powf(3.8)).exp();
                                let mask = col_mask * y_mask * safe * local_open * strength;
                                let sign = if b_idx.is_multiple_of(2) { 1.0 } else { -1.0 };

                                let dv = (sign * (0.095 + 0.145 * h) - ny * 0.115 * h) * mask;
                                let du = -(cell - 0.5) * 0.028 * h * mask;
                                (du, dv)
                            }
                        }

                        DimensionalStyle::Tesseract => {
                            let env_x = (1.0 - sx * sx).max(0.0).powf(1.38) * (-sx * sx * 0.42).exp();
                            let acoustic = 0.36
                                + 0.40 * (0.5 + 0.5 * (sx * 3.6 * pi - phase * 1.1).cos())
                                + 0.24 * (0.5 + 0.5 * (sx * 6.4 * pi + phase * 1.5).sin());
                            let local_h = (0.56 * env_x * (acoustic * 0.75 + band_drive * 0.45)).max(0.09);
                            let env_y = (-(any / local_h).powf(2.8)).exp();
                            let env = env_x * env_y * safe * voice_gain;

                            let k_str = 21.0 * pi;
                            let s = (sx * k_str - phase * 1.8).sin();
                            let c = (sx * k_str - phase * 1.8).cos();
                            let carrier = (sx * 2.4 * pi - phase * 0.95).sin();
                            let dv = (s * 0.165 + carrier * 0.070 * (ny * 2.2).cos()) * env;
                            let du = (-c * 0.011 + (ny * 3.0 * pi).sin() * 0.012 * carrier) * env;
                            (du, dv)
                        }

                        DimensionalStyle::Torsion => {
                            let env_x = (1.0 - sx * sx).max(0.0).powf(1.35) * (-sx * sx * 0.34).exp();
                            let env_y = (-ny * ny * 8.6).exp();
                            let env = env_x * env_y * safe * voice_gain;

                            let k = 3.2 * pi;
                            let s = (sx * k - phase * 1.15).sin()
                                + 0.28 * (sx * k * 2.0 + phase * 1.4).sin();
                            let c = (sx * k - phase * 1.15).cos()
                                + 0.56 * (sx * k * 2.0 + phase * 1.4).cos();
                            let du = (-2.0 * 8.6 * ny * s * env) * 0.0085;
                            let dv = -(k * c * env) * 0.022 * (1.0 - 0.28 * ny * ny);
                            (du, dv)
                        }
                    }
                }
            };

            let mag = du.hypot(dv);
            if mag > max_displacement {
                max_displacement = mag;
            }
            let src_u = (u + du).clamp(0.0, 1.0);
            let src_v = (v + dv).clamp(0.0, 1.0);
            vertices.push(MeshVertex {
                from_x: src_u,
                from_y: src_v,
                to_x: u,
                to_y: v,
                to_z: 0.0,
            });
        }
    }

    let alpha = smoothstep(0.0, 0.14, open);
    Some(MeshFrame {
        vertices,
        alpha,
        max_displacement,
    })
}

// ── Native macOS WindowServer CABackdropLayer + CAMeshTransform binding ──────

static CTRL: OnceLock<(Mutex<WaveControl>, Condvar)> = OnceLock::new();
static ANIM_STARTED: AtomicBool = AtomicBool::new(false);
static WAVE_ATTACHED: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "macos")]
static WAVE_VIEW_PTR: AtomicUsize = AtomicUsize::new(0);
#[cfg(target_os = "macos")]
static BACKDROP_LAYER_PTR: AtomicUsize = AtomicUsize::new(0);
#[cfg(target_os = "macos")]
static FRAME_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

fn control() -> &'static (Mutex<WaveControl>, Condvar) {
    CTRL.get_or_init(|| (Mutex::new(WaveControl::default()), Condvar::new()))
}

pub fn is_attached() -> bool {
    WAVE_ATTACHED.load(Ordering::SeqCst)
}

pub fn current_style() -> DimensionalStyle {
    control().0.lock().unwrap().style
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use std::ffi::c_void;

    use objc2::msg_send;
    use objc2::rc::autoreleasepool;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_foundation::{NSNumber, NSPoint, NSRect, NSSize, NSString};

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGColorCreateGenericRGB(r: f64, g: f64, b: f64, a: f64) -> *mut c_void;
        fn CGColorRelease(color: *const c_void);
    }

    /// Main thread only. Creates the dedicated transparent `NSView` hosting:
    /// `root_layer -> wrap_layer (allowsGroupBlending = NO, radial CAGradientLayer mask)
    ///             -> CABackdropLayer (scale = 1.0, windowServerAware = YES, filters = nil)`
    pub unsafe fn attach_wave_view(content: *mut AnyObject, webview: *mut AnyObject) -> bool {
        autoreleasepool(|_| {
            let Some(view_cls) = AnyClass::get(c"NSView") else { return false };
            let Some(layer_cls) = AnyClass::get(c"CALayer") else { return false };
            let Some(grad_cls) = AnyClass::get(c"CAGradientLayer") else { return false };
            let Some(bd_cls) = AnyClass::get(c"CABackdropLayer") else { return false };
            let Some(arr_cls) = AnyClass::get(c"NSArray") else { return false };
            if AnyClass::get(c"CAMeshTransform").is_none() {
                return false;
            }

            let frame = NSRect::new(
                NSPoint::new((ENV_W - WAVE_W) * 0.5, 0.0),
                NSSize::new(WAVE_W, WAVE_H),
            );
            let view: *mut AnyObject = msg_send![view_cls, alloc];
            let view: *mut AnyObject = msg_send![view, initWithFrame: frame];
            if view.is_null() {
                return false;
            }
            let _: () = msg_send![view, setAutoresizingMask: 0usize];
            let _: () = msg_send![view, setWantsLayer: true];
            let _: () = msg_send![view, setAlphaValue: 0.0f64];
            let _: () = msg_send![view, setHidden: true];

            let root_layer: *mut AnyObject = msg_send![view, layer];
            if root_layer.is_null() {
                let _: () = msg_send![view, release];
                return false;
            }

            let win: *mut AnyObject = msg_send![content, window];
            let backing_scale = if !win.is_null() {
                let s: f64 = msg_send![win, backingScaleFactor];
                if s.is_finite() && s >= 1.0 { s.min(4.0) } else { 2.0 }
            } else {
                2.0
            };

            let bounds = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WAVE_W, WAVE_H));

            // Wrapper CALayer with allowsGroupBlending = NO and hardware radial gradient mask:
            // eliminates any rectangular WindowServer backdrop seam without disabling capture.
            let wrap: *mut AnyObject = msg_send![layer_cls, layer];
            let _: () = msg_send![wrap, setFrame: bounds];
            let agb_key = NSString::from_str("allowsGroupBlending");
            let agb_no = NSNumber::new_bool(false);
            let _: () = msg_send![wrap, setValue: &*agb_no, forKey: &*agb_key];

            let mask: *mut AnyObject = msg_send![grad_cls, layer];
            let _: () = msg_send![mask, setFrame: bounds];
            let radial = NSString::from_str("radial");
            let _: () = msg_send![mask, setType: &*radial];
            let _: () = msg_send![mask, setStartPoint: NSPoint::new(0.5, 0.5)];
            let _: () = msg_send![mask, setEndPoint: NSPoint::new(0.98, 0.98)];

            let white = CGColorCreateGenericRGB(1.0, 1.0, 1.0, 1.0);
            let clear = CGColorCreateGenericRGB(1.0, 1.0, 1.0, 0.0);
            if !white.is_null() && !clear.is_null() {
                let color_ptrs: [*mut AnyObject; 3] = [
                    white as *mut AnyObject,
                    white as *mut AnyObject,
                    clear as *mut AnyObject,
                ];
                let colors: *mut AnyObject =
                    msg_send![arr_cls, arrayWithObjects: color_ptrs.as_ptr(), count: 3usize];
                let _: () = msg_send![mask, setColors: colors];

                let l0 = NSNumber::new_f64(0.0);
                let l1 = NSNumber::new_f64(0.72);
                let l2 = NSNumber::new_f64(1.0);
                let loc_ptrs: [*const AnyObject; 3] = [
                    (&*l0 as *const NSNumber).cast(),
                    (&*l1 as *const NSNumber).cast(),
                    (&*l2 as *const NSNumber).cast(),
                ];
                let locs: *mut AnyObject =
                    msg_send![arr_cls, arrayWithObjects: loc_ptrs.as_ptr(), count: 3usize];
                let _: () = msg_send![mask, setLocations: locs];
            }
            if !white.is_null() {
                CGColorRelease(white);
            }
            if !clear.is_null() {
                CGColorRelease(clear);
            }
            let _: () = msg_send![wrap, setMask: mask];

            // Pure colorless WindowServer CABackdropLayer: scale = 1.0, filters = nil.
            let bd: *mut AnyObject = msg_send![bd_cls, layer];
            let _: () = msg_send![bd, setFrame: bounds];
            let _: () = msg_send![bd, setContentsScale: backing_scale];
            let scale_key = NSString::from_str("scale");
            let scale_one = NSNumber::new_f64(1.0);
            let _: () = msg_send![bd, setValue: &*scale_one, forKey: &*scale_key];
            let wsa_key = NSString::from_str("windowServerAware");
            let wsa_yes = NSNumber::new_bool(true);
            let _: () = msg_send![bd, setValue: &*wsa_yes, forKey: &*wsa_key];
            let grp_key = NSString::from_str("groupName");
            let grp_val = NSString::from_str("vox-dimensional-refraction");
            let _: () = msg_send![bd, setValue: &*grp_val, forKey: &*grp_key];

            let _: () = msg_send![wrap, addSublayer: bd];
            let _: () = msg_send![root_layer, addSublayer: wrap];

            // NSWindowBelow = -1 relative to webview so panels layer cleanly above when open.
            let _: () = msg_send![
                content,
                addSubview: view,
                positioned: -1isize,
                relativeTo: webview
            ];
            let _: () = msg_send![view, release];

            WAVE_VIEW_PTR.store(view as usize, Ordering::SeqCst);
            BACKDROP_LAYER_PTR.store(bd as usize, Ordering::SeqCst);
            true
        })
    }

    /// Main thread only. Commits the latest `CAMeshTransform` (or hides the
    /// backdrop completely when `None`) with implicit CoreAnimation disabled.
    pub unsafe fn present_mesh(frame: Option<MeshFrame>) {
        autoreleasepool(|_| {
            let view = WAVE_VIEW_PTR.load(Ordering::SeqCst) as *mut AnyObject;
            let bd = BACKDROP_LAYER_PTR.load(Ordering::SeqCst) as *mut AnyObject;
            if view.is_null() || bd.is_null() {
                return;
            }

            let tx_cls = AnyClass::get(c"CATransaction");
            if let Some(tx) = tx_cls {
                let _: () = msg_send![tx, begin];
                let _: () = msg_send![tx, setDisableActions: true];
            }

            let mesh_key = NSString::from_str("meshTransform");
            match frame {
                None => {
                    let nil: *mut AnyObject = std::ptr::null_mut();
                    let _: () = msg_send![bd, setValue: nil, forKey: &*mesh_key];
                    let _: () = msg_send![view, setAlphaValue: 0.0f64];
                    let _: () = msg_send![view, setHidden: true];
                }
                Some(f) => {
                    if let Some(mesh_cls) = AnyClass::get(c"CAMeshTransform") {
                        let faces = static_mesh_faces();
                        let depth_norm = NSString::from_str("none");
                        let mesh: *mut AnyObject = msg_send![
                            mesh_cls,
                            meshTransformWithVertexCount: f.vertices.len(),
                            vertices: f.vertices.as_ptr() as *const c_void,
                            faceCount: faces.len(),
                            faces: faces.as_ptr() as *const c_void,
                            depthNormalization: &*depth_norm
                        ];
                        if !mesh.is_null() {
                            let _: () = msg_send![bd, setValue: mesh, forKey: &*mesh_key];
                        }
                    }
                    let was_hidden: bool = msg_send![view, isHidden];
                    if was_hidden {
                        let _: () = msg_send![view, setHidden: false];
                    }
                    let _: () = msg_send![view, setAlphaValue: f.alpha];
                }
            }

            if let Some(tx) = tx_cls {
                let _: () = msg_send![tx, commit];
            }
        });
    }
}

/// Attaches the dedicated native `CABackdropLayer` + `CAMeshTransform`
/// dimensional refraction wave under `webview` inside `content` and starts
/// the parked animator thread.
///
/// # Safety
/// Must be called on the macOS main thread with valid `NSView` pointers for
/// `content` and `webview`.
#[cfg(target_os = "macos")]
pub unsafe fn attach(
    app: &AppHandle,
    content: *mut objc2::runtime::AnyObject,
    webview: *mut objc2::runtime::AnyObject,
) -> bool {
    let ok = macos::attach_wave_view(content, webview);
    if ok {
        WAVE_ATTACHED.store(true, Ordering::SeqCst);
        ensure_animator_thread(app.clone());
    }
    ok
}

fn ensure_animator_thread(app: AppHandle) {
    if ANIM_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::Builder::new()
        .name("vox-dimensional-wave".into())
        .spawn(move || animator_loop(app))
        .expect("failed to spawn vox-dimensional-wave animator");
}

fn animator_loop(app: AppHandle) {
    let (lock, cvar) = control();
    let mut open_progress = 0.0f64;
    let mut presence = 0.0f64;
    let mut energy = 0.0f64;
    let mut sm_low = 0.0f64;
    let mut sm_mid = 0.0f64;
    let mut sm_high = 0.0f64;
    let mut phase = 0.0f64;
    let mut last_tick = Instant::now();

    loop {
        // Park completely at 0.0% CPU whenever closed and resting.
        let snap = {
            let mut g = lock.lock().unwrap();
            while !g.want_open && g.close_grace_until.is_none() && open_progress <= 0.0005 {
                g = cvar.wait(g).unwrap();
                last_tick = Instant::now();
            }
            *g
        };

        let now = Instant::now();
        let dt = now
            .saturating_duration_since(last_tick)
            .as_secs_f64()
            .clamp(0.001, 0.050);
        last_tick = now;

        let grace_active = snap.close_grace_until.is_some_and(|t| now < t);
        let effective_open = (snap.want_open || grace_active) && !snap.panels_open;
        let closing = !effective_open;

        if effective_open {
            let open_dur = 0.62;
            let rem = 1.0 - open_progress;
            open_progress = (open_progress + (dt / open_dur) * (0.42 + 1.45 * rem)).min(1.0);
        } else {
            let close_dur = if snap.panels_open { 0.16 } else { 0.56 };
            let speed = 0.54 + 1.12 * (open_progress * std::f64::consts::PI * 0.85).sin();
            open_progress = (open_progress - (dt / close_dur) * speed).max(0.0);
            if !grace_active {
                let mut g = lock.lock().unwrap();
                if !g.want_open {
                    g.close_grace_until = None;
                }
            }
        }

        if !effective_open && open_progress <= 0.0015 {
            open_progress = 0.0;
            energy = 0.0;
            sm_low = 0.0;
            sm_mid = 0.0;
            sm_high = 0.0;
            dispatch_mesh(&app, None);
            continue;
        }

        let target_p = if effective_open {
            snap.mode.target_presence()
        } else {
            presence
        };
        presence += (target_p - presence) * (1.0 - (-dt * 8.0).exp());

        let tempo = if effective_open { snap.mode.tempo() } else { 0.85 };
        phase += dt * tempo * 2.65;

        // Live 3-band voice envelope (fresh within 180ms) vs organic cadence.
        let fresh_live = snap
            .live_at
            .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(180))
            .then_some(snap.live_rms)
            .flatten();

        let (target_e, raw_l, raw_m, raw_h) = if let Some(rms) = fresh_live {
            let norm = (rms.max(0.0) / 0.13).sqrt().min(1.0);
            let e = norm.max(snap.mode.base_energy() * 0.42);
            (e, snap.live_low, snap.live_mid, snap.live_high)
        } else {
            let e = match snap.mode {
                WaveMode::Thinking => 0.30 + 0.14 * (phase * 0.85).sin(),
                WaveMode::Active => 0.16 + 0.08 * (phase * 0.65).sin(),
                WaveMode::Rest => 0.08,
                _ => {
                    let cad = 0.5 + 0.5 * (phase * 1.55).sin() * (phase * 0.68 + 0.6).cos();
                    0.28 + 0.44 * cad
                }
            };
            (e, e, e * 0.86, e * 0.68)
        };

        let e_rate = if target_e > energy { 22.0 } else { 8.0 };
        energy += (target_e - energy) * (1.0 - (-dt * e_rate).exp());
        let b_up = 1.0 - (-dt * 24.0).exp();
        let b_dn = 1.0 - (-dt * 9.0).exp();
        sm_low += (raw_l - sm_low) * if raw_l > sm_low { b_up } else { b_dn };
        sm_mid += (raw_m - sm_mid) * if raw_m > sm_mid { b_up } else { b_dn };
        sm_high += (raw_h - sm_high) * if raw_h > sm_high { b_up } else { b_dn };

        let frame = build_dimensional_mesh(
            snap.style,
            open_progress,
            closing,
            presence,
            energy,
            sm_low,
            sm_mid,
            sm_high,
            phase,
            snap.mode,
        );
        dispatch_mesh(&app, frame);

        // ~90 Hz native update cadence (smooth on 60Hz and 120Hz ProMotion).
        std::thread::sleep(Duration::from_millis(11));
    }
}

fn dispatch_mesh(app: &AppHandle, frame: Option<MeshFrame>) {
    #[cfg(target_os = "macos")]
    {
        let is_hide = frame.is_none();
        // Backpressure guard: skip intermediate frames if main thread is busy,
        // except final hide which must always land deterministically.
        if !is_hide && FRAME_IN_FLIGHT.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.run_on_main_thread(move || unsafe {
                macos::present_mesh(frame);
                FRAME_IN_FLIGHT.store(false, Ordering::SeqCst);
            });
        } else {
            FRAME_IN_FLIGHT.store(false, Ordering::SeqCst);
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (app, frame);
}

pub fn update_state(state_name: &str, panels_open: bool) {
    let (lock, cvar) = control();
    let mut g = lock.lock().unwrap();
    let mode = WaveMode::from_state(state_name);
    let should_open = mode.is_open() && !panels_open;
    let was_open = g.want_open;

    g.mode = mode;
    g.panels_open = panels_open;
    g.want_open = should_open;

    if should_open {
        g.close_grace_until = None;
    } else if was_open {
        g.close_grace_until = if panels_open {
            None
        } else {
            Some(Instant::now() + Duration::from_millis(85))
        };
        g.live_rms = None;
    }
    cvar.notify_one();
}

pub fn update_panels_open(panels_open: bool) {
    let (lock, cvar) = control();
    let mut g = lock.lock().unwrap();
    if g.panels_open == panels_open {
        return;
    }
    g.panels_open = panels_open;
    g.want_open = g.mode.is_open() && !panels_open;
    if panels_open {
        g.close_grace_until = None;
    }
    cvar.notify_one();
}

pub fn update_audio(rms: Option<f64>, low: f64, mid: f64, high: f64) {
    let (lock, _) = control();
    let mut g = lock.lock().unwrap();
    g.live_rms = rms;
    g.live_low = low.clamp(0.0, 1.0);
    g.live_mid = mid.clamp(0.0, 1.0);
    g.live_high = high.clamp(0.0, 1.0);
    g.live_at = rms.map(|_| Instant::now());
}

pub fn update_style(style_name: &str) -> Option<DimensionalStyle> {
    let parsed = DimensionalStyle::from_name(style_name)?;
    let (lock, cvar) = control();
    let mut g = lock.lock().unwrap();
    g.style = parsed;
    cvar.notify_one();
    Some(parsed)
}

#[tauri::command]
pub fn set_wave_state(_window: WebviewWindow, state: String, panels_open: bool) {
    update_state(&state, panels_open);
}

#[tauri::command]
pub fn set_wave_audio(rms: Option<f64>, low: f64, mid: f64, high: f64) {
    update_audio(rms, low, mid, high);
}

#[tauri::command]
pub fn set_wave_style(style: String) -> String {
    let active = update_style(&style).unwrap_or_else(current_style);
    active.as_str().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_STYLES: [DimensionalStyle; 5] = [
        DimensionalStyle::Lensing,
        DimensionalStyle::Rift,
        DimensionalStyle::Echelon,
        DimensionalStyle::Tesseract,
        DimensionalStyle::Torsion,
    ];

    #[test]
    fn resting_wave_produces_no_mesh() {
        for style in ALL_STYLES {
            assert!(
                build_dimensional_mesh(style, 0.0, false, 1.0, 0.5, 0.5, 0.5, 0.5, 0.0, WaveMode::Rest)
                    .is_none()
            );
            assert!(
                build_dimensional_mesh(style, 0.0, true, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, WaveMode::Rest)
                    .is_none()
            );
        }
        assert!(!WaveMode::from_state("idle").is_open());
        assert!(!WaveMode::from_state("running").is_open());
    }

    #[test]
    fn all_five_dimensional_styles_have_seamless_zero_border_and_valid_uvs() {
        let faces = static_mesh_faces();
        assert_eq!(faces.len(), MESH_COLS * MESH_ROWS);
        let expected_verts = (MESH_COLS + 1) * (MESH_ROWS + 1);
        let stride = MESH_COLS + 1;

        for style in ALL_STYLES {
            let f = build_dimensional_mesh(
                style,
                1.0,
                false,
                1.0,
                0.85,
                0.88,
                0.76,
                0.64,
                1.35,
                WaveMode::Speaking,
            )
            .expect("active speaking mesh");

            assert_eq!(f.vertices.len(), expected_verts);
            assert!(
                f.max_displacement > 0.015,
                "{style:?} produced negligible distortion: {}",
                f.max_displacement
            );

            // Every UV stays clamped within [0, 1] and every perimeter vertex
            // has exact zero displacement (zero WindowServer seam).
            for j in 0..=MESH_ROWS {
                for i in 0..=MESH_COLS {
                    let v = f.vertices[j * stride + i];
                    assert!((0.0..=1.0).contains(&v.from_x));
                    assert!((0.0..=1.0).contains(&v.from_y));
                    assert_eq!(v.to_z, 0.0);
                    if i == 0 || i == MESH_COLS || j == 0 || j == MESH_ROWS {
                        assert!(
                            (v.from_x - v.to_x).abs() < 1e-9 && (v.from_y - v.to_y).abs() < 1e-9,
                            "{style:?} non-zero border displacement at ({i}, {j})"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn opening_and_closing_unfurl_horizontally_from_center_and_ramp_from_zero() {
        for style in ALL_STYLES {
            let early = build_dimensional_mesh(
                style,
                0.15,
                false,
                1.0,
                0.65,
                0.6,
                0.5,
                0.4,
                0.4,
                WaveMode::Speaking,
            )
            .expect("early open mesh");
            let full = build_dimensional_mesh(
                style,
                1.0,
                false,
                1.0,
                0.65,
                0.6,
                0.5,
                0.4,
                0.4,
                WaveMode::Speaking,
            )
            .expect("full open mesh");

            assert!(
                early.max_displacement < full.max_displacement * 0.65,
                "{style:?} did not ramp distortion smoothly from zero"
            );

            // Verify outer horizontal wings (|nx| > 0.72) remain completely
            // undisturbed early in the opening animation.
            let mid_row = MESH_ROWS / 2;
            let stride = MESH_COLS + 1;
            let left_wing = early.vertices[mid_row * stride + 8];
            let right_wing = early.vertices[mid_row * stride + (MESH_COLS - 8)];
            assert!((left_wing.from_x - left_wing.to_x).abs() < 1e-9);
            assert!((left_wing.from_y - left_wing.to_y).abs() < 1e-9);
            assert!((right_wing.from_x - right_wing.to_x).abs() < 1e-9);
            assert!((right_wing.from_y - right_wing.to_y).abs() < 1e-9);
        }
    }

    #[test]
    fn style_parsing_supports_all_five_variants() {
        assert_eq!(DimensionalStyle::from_name("lensing"), Some(DimensionalStyle::Lensing));
        assert_eq!(DimensionalStyle::from_name("rift"), Some(DimensionalStyle::Rift));
        assert_eq!(DimensionalStyle::from_name("echelon"), Some(DimensionalStyle::Echelon));
        assert_eq!(DimensionalStyle::from_name("tesseract"), Some(DimensionalStyle::Tesseract));
        assert_eq!(DimensionalStyle::from_name("torsion"), Some(DimensionalStyle::Torsion));
        assert_eq!(DimensionalStyle::from_name("unknown"), None);
    }
}
