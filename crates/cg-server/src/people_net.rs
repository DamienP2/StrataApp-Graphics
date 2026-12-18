//! The model finding the people, run on the graphics card when the machine
//! has an ONNX Runtime able to (CUDA, DirectML, CoreML), else on the
//! processor (tract, on several cores).
//!
//! ONNX Runtime is not built in: it is loaded when a camera asks for the
//! graphics card, from `STRATA_ONNXRUNTIME` (or `ORT_DYLIB_PATH`), next to
//! the server, or where the system finds libraries. Without it, or without
//! a graphics card it can use, the processor finds them.
//!
//! The Core installs it for every plugin (Hardware › GPU, docs/APPLIS.md of
//! the Core): it gives `STRATA_ONNXRUNTIME`, and the folder of ONNX Runtime
//! and of the CUDA libraries first in `LD_LIBRARY_PATH`, where the CUDA
//! provider finds cuDNN, cuBLAS… when it is loaded.

use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};
use tract_linalg::multithread::{multithread_tract_scope, Executor};
use tract_onnx::prelude::*;

/// Where the people are found.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Processor {
    /// The graphics card when there is one ONNX Runtime can use, else the processor.
    #[default]
    Auto,
    Gpu,
    Cpu,
}

/// The model's input and output: one picture of `w` × `h`, RGB from 0 to 1,
/// colour by colour; how much of a person each point is.
pub struct Engine {
    run: Run,
    /// What it runs on, for the page.
    pub device: Device,
}

enum Run {
    Cpu(Arc<TypedRunnableModel>, Executor),
    Gpu(Box<ort::session::Session>),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    /// "gpu" or "cpu".
    pub kind: &'static str,
    /// The graphics card's runtime ("CUDA", "DirectML", "CoreML").
    #[serde(skip_serializing_if = "String::is_empty")]
    pub provider: String,
    /// The processor's cores used.
    #[serde(skip_serializing_if = "is_zero")]
    pub threads: usize,
    /// Why the graphics card is not used, when it was asked for.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub no_gpu: String,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// The cores a camera's people take: half the machine, four at most (the
/// outputs draw meanwhile).
fn threads() -> usize {
    let n = std::thread::available_parallelism().map_or(2, |n| n.get());
    (n / 2).clamp(1, 4)
}

impl Engine {
    pub fn new(model: &'static [u8], w: usize, h: usize, p: Processor) -> Result<Self, String> {
        let mut no_gpu = String::new();
        if p != Processor::Cpu {
            match gpu(model) {
                Ok((session, provider)) => {
                    return Ok(Self {
                        run: Run::Gpu(Box::new(session)),
                        device: Device {
                            kind: "gpu",
                            provider,
                            ..Device::default()
                        },
                    })
                }
                Err(e) => no_gpu = e,
            }
        }
        let net = cpu(model, w, h).ok_or("The people model cannot be read")?;
        let n = threads();
        let executor = if n > 1 {
            Executor::multithread_with_name(n, "cg-people-net")
        } else {
            Executor::SingleThread
        };
        Ok(Self {
            run: Run::Cpu(net, executor),
            device: Device {
                kind: "cpu",
                threads: n,
                // Auto says nothing when there is no graphics card.
                no_gpu: if p == Processor::Gpu {
                    no_gpu
                } else {
                    String::new()
                },
                ..Device::default()
            },
        })
    }

    /// How much of a person each point of `x` (1 × 3 × h × w) is.
    pub fn run(&mut self, x: Vec<f32>, w: usize, h: usize) -> anyhow::Result<Vec<f32>> {
        match &mut self.run {
            Run::Cpu(net, executor) => {
                let input = tract_ndarray::Array4::from_shape_vec((1, 3, h, w), x)?.into_tensor();
                let out =
                    multithread_tract_scope(executor.clone(), || net.run(tvec!(input.into())))?;
                Ok(out[0]
                    .to_plain_array_view::<f32>()?
                    .iter()
                    .copied()
                    .collect())
            }
            Run::Gpu(session) => {
                let input = ort::value::Tensor::from_array(([1usize, 3, h, w], x))
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                let out = session
                    .run(ort::inputs![input])
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                let (_, people) = out[0]
                    .try_extract_tensor::<f32>()
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                Ok(people.to_vec())
            }
        }
    }
}

/// The model for the processor, read once.
fn cpu(model: &'static [u8], w: usize, h: usize) -> Option<Arc<TypedRunnableModel>> {
    static NET: OnceLock<Option<Arc<TypedRunnableModel>>> = OnceLock::new();
    NET.get_or_init(|| {
        let read = || -> TractResult<Arc<TypedRunnableModel>> {
            tract_onnx::onnx()
                .model_for_read(&mut &model[..])?
                .with_input_fact(0, f32::fact([1, 3, h, w]).into())?
                .into_optimized()?
                .into_runnable()
        };
        read()
            .map_err(|e| tracing::error!("the people model cannot be read: {e}"))
            .ok()
    })
    .clone()
}

/// ONNX Runtime, loaded once.
fn runtime() -> Result<(), String> {
    static LOADED: OnceLock<Result<(), String>> = OnceLock::new();
    LOADED
        .get_or_init(|| {
            let named = ["STRATA_ONNXRUNTIME", "ORT_DYLIB_PATH"]
                .iter()
                .filter_map(std::env::var_os)
                .map(std::path::PathBuf::from);
            let file = if cfg!(windows) {
                "onnxruntime.dll"
            } else if cfg!(target_os = "macos") {
                "libonnxruntime.dylib"
            } else {
                "libonnxruntime.so"
            };
            let beside = std::env::current_exe()
                .ok()
                .and_then(|e| e.parent().map(|d| [d.join(file), d.join("lib").join(file)]))
                .into_iter()
                .flatten()
                .filter(|p| p.exists());
            // Else where the system finds libraries.
            let found = named.chain(beside).next();
            let searched = found.is_none();
            let path = found.unwrap_or_else(|| file.into());
            // ort waits forever on a library it cannot load: looked at first.
            usable(&path).map_err(|e| {
                // Nowhere: the Core installs it.
                if searched && e.starts_with(&format!("ONNX Runtime: {file}: ")) {
                    NOT_INSTALLED.to_string()
                } else {
                    e
                }
            })?;
            // A library that is not ONNX Runtime must not stop the server.
            let loaded = std::panic::catch_unwind(|| ort::init_from(&path).map(|b| b.commit()));
            match loaded {
                Ok(Ok(_)) => {
                    tracing::info!("ONNX Runtime loaded from {}", path.display());
                    Ok(())
                }
                Ok(Err(e)) => Err(format!("ONNX Runtime: {e}")),
                Err(_) => Err(format!("ONNX Runtime: {} cannot be used", path.display())),
            }
        })
        .clone()
}

/// Said when no ONNX Runtime is found (the page translates it).
pub const NOT_INSTALLED: &str =
    "ONNX Runtime is not installed: install the GPU acceleration in Core › Hardware › GPU";

/// What the loader said (dlerror: the file is missing, a library it needs
/// is missing…), not only that it failed.
fn load_error(e: &libloading::Error) -> String {
    use std::error::Error;
    let mut said = e.to_string();
    let mut cause = e.source();
    while let Some(c) = cause {
        said = c.to_string();
        cause = c.source();
    }
    said
}

/// The oldest ONNX Runtime the server works with (1.20).
const ORT_MINOR: u32 = 20;

/// The beginning of ONNX Runtime's table of functions.
#[repr(C)]
struct ApiBase {
    get_api: unsafe extern "C" fn(u32) -> *const std::ffi::c_void,
    get_version_string: unsafe extern "C" fn() -> *const std::ffi::c_char,
}

/// Whether `path` is an ONNX Runtime the server can load (its version too).
fn usable(path: &std::path::Path) -> Result<(), String> {
    // SAFETY: loading a library runs its initialisers; the file is ONNX
    // Runtime's, from where the administrator put it (or the system's).
    let lib = unsafe { libloading::Library::new(path) }
        .map_err(|e| format!("ONNX Runtime: {}", load_error(&e)))?;
    // SAFETY: the symbol ONNX Runtime exports, of this type.
    let base = unsafe { lib.get::<unsafe extern "C" fn() -> *const ApiBase>(b"OrtGetApiBase") }
        .map_err(|_| format!("ONNX Runtime: {} is not ONNX Runtime", path.display()))?;
    // SAFETY: it gives its table, which lives as long as the library.
    let version = unsafe {
        let base = base();
        if base.is_null() {
            return Err("ONNX Runtime: no functions".into());
        }
        std::ffi::CStr::from_ptr(((*base).get_version_string)())
            .to_string_lossy()
            .into_owned()
    };
    let minor = version
        .split('.')
        .nth(1)
        .and_then(|m| m.parse::<u32>().ok())
        .unwrap_or(0);
    if minor < ORT_MINOR {
        return Err(format!(
            "ONNX Runtime {version}: 1.{ORT_MINOR} or later is needed"
        ));
    }
    Ok(())
}

/// The model on the first graphics card runtime that takes it.
fn gpu(model: &[u8]) -> Result<(ort::session::Session, String), String> {
    runtime()?;
    use ort::ep;
    let tries: Vec<(&str, ep::ExecutionProviderDispatch)> = if cfg!(target_os = "macos") {
        vec![("CoreML", ep::CoreML::default().build())]
    } else if cfg!(windows) {
        vec![
            ("CUDA", ep::CUDA::default().build()),
            ("DirectML", ep::DirectML::default().build()),
        ]
    } else {
        vec![("CUDA", ep::CUDA::default().build())]
    };
    let mut why = String::from("No graphics card ONNX Runtime can use");
    for (name, provider) in tries {
        let session = ort::session::Session::builder()
            .map_err(|e| e.to_string())
            .and_then(|b| {
                b.with_execution_providers([provider.error_on_failure()])
                    .map_err(|e| e.to_string())
            })
            .and_then(|mut b| b.commit_from_memory(model).map_err(|e| e.to_string()));
        match session {
            Ok(s) => return Ok((s, name.to_string())),
            Err(e) => why = format!("{name}: {e}"),
        }
    }
    Err(why)
}

/// The empty set's model, fetched on demand (`crate::people_models::PLATE`):
/// on the graphics card only (the processor is too slow for it: the camera
/// keeps the built-in one).
pub struct Fine {
    session: ort::session::Session,
    pub device: Device,
}

impl Fine {
    pub fn new(file: &std::path::Path) -> Result<Self, String> {
        let bytes = std::fs::read(file).map_err(|e| e.to_string())?;
        let (session, provider) = match gpu(&bytes) {
            Ok(s) => s,
            // The tests run it on the processor.
            Err(e) if cfg!(test) => cpu_session(&bytes).map_err(|_| e)?,
            Err(e) => return Err(e),
        };
        Ok(Self {
            session,
            device: Device {
                kind: "gpu",
                provider,
                ..Device::default()
            },
        })
    }

    /// How much of a person each point of `src` (1 × 3 × h × w, RGB from 0
    /// to 1) is, `bgr` the empty set the same way.
    pub fn run(
        &mut self,
        src: Vec<f32>,
        bgr: Vec<f32>,
        w: usize,
        h: usize,
    ) -> anyhow::Result<Vec<f32>> {
        let e = |e: ort::Error| anyhow::anyhow!("{e}");
        let t = |x: Vec<f32>| ort::value::Tensor::from_array(([1usize, 3, h, w], x));
        let o = self
            .session
            .run(ort::inputs!["src" => t(src).map_err(e)?, "bgr" => t(bgr).map_err(e)?])
            .map_err(e)?;
        let out = o["pha"].try_extract_tensor::<f32>().map_err(e)?.1.to_vec();
        if out.len() != w * h {
            anyhow::bail!("the model gave {} points", out.len());
        }
        Ok(out)
    }
}

/// Where a model of the Core runs (`crate::people_ai`).
#[derive(Debug, Clone, Default)]
pub struct Place {
    /// The graphics card (its CUDA number), none: the processor.
    pub gpu: Option<i32>,
    /// TensorRT (FP16) when the machine has it, its engines kept there.
    pub tensorrt: Option<std::path::PathBuf>,
    /// TensorRT's shapes for the model's input: smallest, largest, most used
    /// (`input:1x3x288x320`…).
    pub shapes: Option<[String; 3]>,
}

/// Whether the Core gave TensorRT (`STRATA_TENSORRT`, read at launch).
pub fn has_tensorrt() -> bool {
    std::env::var_os("STRATA_TENSORRT").is_some_and(|p| std::path::Path::new(&p).exists())
}

/// A model of the Core (its file, with its data beside it) where `place`
/// says: TensorRT in FP16 then CUDA on its card, else the processor. The
/// runtime used.
pub fn ai_session(
    file: &std::path::Path,
    place: &Place,
) -> Result<(ort::session::Session, String), String> {
    runtime()?;
    use ort::ep;
    let build = |eps: Vec<ep::ExecutionProviderDispatch>| {
        ort::session::Session::builder()
            .map_err(|e| e.to_string())
            .and_then(|b| b.with_execution_providers(eps).map_err(|e| e.to_string()))
            .and_then(|mut b| b.commit_from_file(file).map_err(|e| e.to_string()))
    };
    let Some(card) = place.gpu else {
        let s = ort::session::Session::builder()
            .map_err(|e| e.to_string())?
            .with_intra_threads(threads())
            .map_err(|e| e.to_string())?
            .commit_from_file(file)
            .map_err(|e| e.to_string())?;
        return Ok((s, "CPU".into()));
    };
    let cuda = || {
        ep::CUDA::default()
            .with_device_id(card)
            .build()
            .error_on_failure()
    };
    let mut why = String::new();
    if let Some(cache) = place.tensorrt.as_ref().filter(|_| has_tensorrt()) {
        let _ = std::fs::create_dir_all(cache);
        let mut trt = ep::TensorRT::default()
            .with_device_id(card)
            .with_fp16(true)
            .with_engine_cache(true)
            .with_engine_cache_path(cache.display())
            .with_timing_cache(true)
            .with_timing_cache_path(cache.display());
        if let Some([min, max, opt]) = &place.shapes {
            trt = trt
                .with_profile_min_shapes(min)
                .with_profile_max_shapes(max)
                .with_profile_opt_shapes(opt);
        }
        match build(vec![trt.build().error_on_failure(), cuda()]) {
            Ok(s) => return Ok((s, "TensorRT FP16".into())),
            Err(e) => {
                tracing::warn!("people: TensorRT: {e}");
                why = format!("TensorRT: {e}");
            }
        }
    }
    match build(vec![cuda()]) {
        Ok(s) => Ok((s, "CUDA".into())),
        Err(e) if why.is_empty() => Err(format!("CUDA: {e}")),
        Err(e) => Err(format!("{why}; CUDA: {e}")),
    }
}

/// ONNX Runtime on the processor (tests).
fn cpu_session(model: &[u8]) -> Result<(ort::session::Session, String), String> {
    runtime()?;
    ort::session::Session::builder()
        .and_then(|mut b| b.commit_from_memory(model))
        .map(|s| (s, "CPU".to_string()))
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The empty set's model, on a picture of the test set of
    /// `STRATA_TEST_PEOPLE` (`frame.png`, `plate.png`, `gt.png`, the models),
    /// with ONNX Runtime from `STRATA_ONNXRUNTIME`: skipped without them.
    #[test]
    fn the_plate_model_finds_the_people() {
        let Some(dir) = std::env::var_os("STRATA_TEST_PEOPLE").map(std::path::PathBuf::from) else {
            return;
        };
        let rgb = |f: &str| {
            let img = image::open(dir.join(f)).unwrap().to_rgb8();
            let (w, h) = (img.width() as usize, img.height() as usize);
            let n = w * h;
            let mut x = vec![0f32; 3 * n];
            for (i, p) in img.pixels().enumerate() {
                for c in 0..3 {
                    x[c * n + i] = p.0[c] as f32 / 255.0;
                }
            }
            (x, w, h)
        };
        let (src, w, h) = rgb("frame.png");
        let (bgr, _, _) = rgb("plate.png");
        let gt: Vec<f32> = image::open(dir.join("gt.png"))
            .unwrap()
            .to_luma8()
            .pixels()
            .map(|p| p.0[0] as f32 / 255.0)
            .collect();
        let iou = |a: &[f32]| {
            let i = a
                .iter()
                .zip(&gt)
                .filter(|(a, g)| **a > 0.5 && **g > 0.5)
                .count();
            let u = a
                .iter()
                .zip(&gt)
                .filter(|(a, g)| **a > 0.5 || **g > 0.5)
                .count();
            i as f64 / u as f64
        };
        let mut plate = Fine::new(&dir.join("bgmv2_mobilenetv2_hd.onnx")).unwrap();
        let a = plate.run(src, bgr, w, h).unwrap();
        assert!(iou(&a) > 0.97, "plate: {}", iou(&a));
    }

    #[test]
    fn the_loader_says_why() {
        let e = usable(std::path::Path::new("/nonexistent/libonnxruntime.so")).unwrap_err();
        assert!(
            e.starts_with("ONNX Runtime: /nonexistent/libonnxruntime.so: "),
            "{e}"
        );
        assert!(!e.contains("dlopen failed"), "{e}");
        // A file that is not a library.
        let e = usable(std::path::Path::new("/proc/self/status")).unwrap_err();
        assert!(!e.contains("dlopen failed"), "{e}");
    }
}
