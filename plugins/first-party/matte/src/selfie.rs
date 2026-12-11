//! `MediaPipe` Selfie Segmenter backend using `tract-tflite` with an in-memory `FlatBuffer` tail patch.

#[cfg(not(target_arch = "wasm32"))]
use alpha2_plugin_sdk::log_level;
use alpha2_plugin_sdk::{Error, Host};
use tract_tflite::internal::tract_core::runtime::Runnable;
use tract_tflite::prelude::*;
use tract_tflite::tflite::{BuiltinOperator, Model, Operator, OperatorCode, TensorType};

use crate::Quality;
use crate::backend::MatteBackend;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ModelDevice {
    Cpu,
    GpuAuto,
    GpuRequired,
}

pub const PERSON_SQUARE_RESOURCE: &str = "person_square.tflite";
pub const PERSON_LANDSCAPE_RESOURCE: &str = "person_landscape.tflite";

const TAIL_OP_COUNT: usize = 4;
const FEATURE_CHANNELS: usize = 16;
const KERNEL_SIDE: usize = 2;
const KERNEL_WEIGHT_COUNT: usize = KERNEL_SIDE * KERNEL_SIDE * FEATURE_CHANNELS;
const MAX_MODEL_SIDE: usize = 2048;
const CUSTOM_DECONV_CODE: &str = "Convolution2DTransposeBias";
const CUSTOM_DECONV_OPTIONS_BYTES: usize = 12;
const SAME_PADDING: i32 = 1;
const DECONV_STRIDE: i32 = 2;
const LOGIT_CLAMP: f32 = 88.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    Square,
    Landscape,
}

#[must_use]
pub fn select_variant(quality: Quality, width: u32, height: u32) -> Variant {
    match quality {
        Quality::Fast => Variant::Landscape,
        Quality::Balanced => Variant::Square,
        Quality::Auto => {
            if u64::from(width) * 4 > u64::from(height) * 5 {
                Variant::Landscape
            } else {
                Variant::Square
            }
        }
    }
}

pub struct SelfieBackend {
    model: Box<dyn Runnable>,
    out_width: usize,
    out_height: usize,
    weights: [f32; KERNEL_WEIGHT_COUNT],
    bias: f32,
    input_scratch: Vec<f32>,
}

struct PatchedTail {
    patched_bytes: Vec<u8>,
    out_width: usize,
    out_height: usize,
    weights: [f32; KERNEL_WEIGHT_COUNT],
    bias: f32,
}

#[cfg(not(target_arch = "wasm32"))]
fn prepare_wgpu(model: TypedModel) -> TractResult<Box<dyn Runnable>> {
    tract_wgpu::try_wgpu_context()?;
    let runtime = tract_tflite::internal::tract_core::runtime::runtime_for_name("wgpu")?
        .ok_or_else(|| TractError::msg("wgpu runtime is not registered"))?;
    runtime.prepare(model)
}

fn prepare_runnable(
    model: TypedModel,
    device: ModelDevice,
    host: Option<&Host>,
) -> TractResult<Box<dyn Runnable>> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        match device {
            ModelDevice::Cpu => Ok(Box::new(model.into_optimized()?.into_runnable()?)),
            ModelDevice::GpuRequired => prepare_wgpu(model),
            ModelDevice::GpuAuto => {
                let fallback = model.clone();
                match prepare_wgpu(model) {
                    Ok(runnable) => Ok(runnable),
                    Err(error) => {
                        if let Some(host) = host {
                            host.log(
                                log_level::WARN,
                                &format!(
                                    "alpha2.matte: GPU model preparation failed ({error}); falling back to CPU"
                                ),
                            );
                        }
                        Ok(Box::new(fallback.into_optimized()?.into_runnable()?))
                    }
                }
            }
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = host;
        match device {
            ModelDevice::GpuRequired => Err(TractError::msg("wgpu is unavailable on wasm32")),
            ModelDevice::Cpu | ModelDevice::GpuAuto => {
                Ok(Box::new(model.into_optimized()?.into_runnable()?))
            }
        }
    }
}

impl SelfieBackend {
    pub fn load(bytes: &[u8], device: ModelDevice, host: Option<&Host>) -> Result<Self, Error> {
        let patched = patch_tail(bytes)?;
        let model = tract_tflite::tflite()
            .model_for_read(&mut patched.patched_bytes.as_slice())
            .and_then(TypedModel::into_decluttered)
            .map_err(|error| Error(format!("tflite model failed to compile: {error}")))?;
        let model = prepare_runnable(model, device, host)
            .map_err(|error| Error(format!("tflite model failed to compile: {error}")))?;
        let input_scratch = vec![0.0_f32; patched.out_height * patched.out_width * 3];
        Ok(Self {
            model,
            out_width: patched.out_width,
            out_height: patched.out_height,
            weights: patched.weights,
            bias: patched.bias,
            input_scratch,
        })
    }
}

impl MatteBackend for SelfieBackend {
    fn output_size(&self) -> (u32, u32) {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "validated <= MAX_MODEL_SIDE (2048)"
        )]
        (self.out_width as u32, self.out_height as u32)
    }

    fn infer(
        &mut self,
        rgba: &[u8],
        width: usize,
        height: usize,
        out: &mut [f32],
    ) -> Result<(), Error> {
        let expected_rgba = width
            .checked_mul(height)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or_else(|| Error("frame dimensions overflow".into()))?;
        if width == 0 || height == 0 || rgba.len() != expected_rgba {
            return Err(Error(
                "frame buffer does not match width x height RGBA8".into(),
            ));
        }
        let expected_out = self.out_width * self.out_height;
        if out.len() != expected_out {
            return Err(Error(
                "output buffer size does not match backend output_size".into(),
            ));
        }

        resample_rgb_nhwc(
            rgba,
            width,
            height,
            self.out_width,
            self.out_height,
            &mut self.input_scratch,
        );
        let input = Tensor::from_shape(
            &[1, self.out_height, self.out_width, 3],
            &self.input_scratch,
        )
        .map_err(|error| Error(format!("failed to build input tensor: {error}")))?;
        let outputs = self
            .model
            .run(tvec!(input.into_tvalue()))
            .map_err(|error| Error(format!("tflite inference failed: {error}")))?;
        let features = outputs
            .first()
            .and_then(|value| value.try_as_plain_ram().ok())
            .and_then(|plain| plain.as_slice::<f32>().ok())
            .ok_or_else(|| Error("tflite model produced no float32 feature tensor".into()))?;

        let feat_w = self.out_width / 2;
        let feat_h = self.out_height / 2;
        let expected_features = feat_w * feat_h * FEATURE_CHANNELS;
        if features.len() != expected_features {
            return Err(Error(format!(
                "unexpected feature tensor length {}, expected {expected_features}",
                features.len()
            )));
        }

        apply_deconv_sigmoid(features, feat_w, feat_h, &self.weights, self.bias, out);
        Ok(())
    }
}

fn builtin_operator(opcode: &OperatorCode<'_>) -> BuiltinOperator {
    // TFLite schema: builtin_code overrides deprecated_builtin_code when non-zero.
    let code = opcode.builtin_code();
    if code != BuiltinOperator::ADD {
        return code;
    }
    let deprecated = opcode.deprecated_builtin_code();
    if deprecated != 0 {
        BuiltinOperator(i32::from(deprecated))
    } else {
        code
    }
}

fn operator_code<'a>(model: &'a Model<'a>, op: &Operator<'a>) -> Result<OperatorCode<'a>, Error> {
    let opcodes = model
        .operator_codes()
        .ok_or_else(|| Error("tflite model missing operator_codes".into()))?;
    let index = usize::try_from(op.opcode_index())
        .map_err(|_| Error("tflite opcode index out of range".into()))?;
    if index >= opcodes.len() {
        return Err(Error("tflite opcode index out of bounds".into()));
    }
    Ok(opcodes.get(index))
}

fn tensor_at<'a>(
    tensors: flatbuffers::Vector<
        'a,
        flatbuffers::ForwardsUOffset<tract_tflite::tflite::Tensor<'a>>,
    >,
    index: i32,
) -> Result<tract_tflite::tflite::Tensor<'a>, Error> {
    let idx = usize::try_from(index).map_err(|_| Error("tflite tensor index negative".into()))?;
    if idx >= tensors.len() {
        return Err(Error("tflite tensor index out of bounds".into()));
    }
    Ok(tensors.get(idx))
}

fn tensor_shape(tensor: &tract_tflite::tflite::Tensor<'_>) -> Result<Vec<i32>, Error> {
    let shape = tensor
        .shape()
        .ok_or_else(|| Error("tflite tensor missing shape".into()))?;
    Ok(shape.iter().collect())
}

fn f16_buffer_bytes<'a>(
    model: &'a Model<'a>,
    tensor: &tract_tflite::tflite::Tensor<'a>,
    expected_count: usize,
) -> Result<&'a [u8], Error> {
    if tensor.type_() != TensorType::FLOAT16 {
        return Err(Error("expected FLOAT16 tensor in tflite tail".into()));
    }
    let buffers = model
        .buffers()
        .ok_or_else(|| Error("tflite model missing buffers".into()))?;
    let buf_idx = usize::try_from(tensor.buffer())
        .map_err(|_| Error("tflite buffer index out of range".into()))?;
    if buf_idx >= buffers.len() {
        return Err(Error("tflite buffer index out of bounds".into()));
    }
    let data = buffers
        .get(buf_idx)
        .data()
        .ok_or_else(|| Error("tflite tail tensor buffer has no data".into()))?;
    let slice = data.bytes();
    if slice.len() != expected_count * 2 {
        return Err(Error(format!(
            "unexpected f16 buffer length {}, expected {}",
            slice.len(),
            expected_count * 2
        )));
    }
    Ok(slice)
}

struct TailDeconvSpec {
    feature_tensor: i32,
    weight_dequant: i32,
    bias_dequant: i32,
}

fn validate_tail_deconv<'a>(
    model: &'a Model<'a>,
    tensors: flatbuffers::Vector<
        'a,
        flatbuffers::ForwardsUOffset<tract_tflite::tflite::Tensor<'a>>,
    >,
    ops: flatbuffers::Vector<'a, flatbuffers::ForwardsUOffset<Operator<'a>>>,
    output_idx: i32,
    out_width: usize,
    out_height: usize,
) -> Result<TailDeconvSpec, Error> {
    let op_count = ops.len();
    let op_logistic = ops.get(op_count - 1);
    let logistic_code = operator_code(model, &op_logistic)?;
    if builtin_operator(&logistic_code) != BuiltinOperator::LOGISTIC {
        return Err(Error("expected trailing LOGISTIC operator".into()));
    }
    let log_in = op_logistic
        .inputs()
        .filter(|v| v.len() == 1)
        .ok_or_else(|| Error("unexpected LOGISTIC inputs".into()))?;
    let log_out = op_logistic
        .outputs()
        .filter(|v| v.len() == 1)
        .ok_or_else(|| Error("unexpected LOGISTIC outputs".into()))?;
    if log_out.get(0) != output_idx {
        return Err(Error(
            "trailing LOGISTIC does not produce subgraph output".into(),
        ));
    }

    let op_deconv = ops.get(op_count - 2);
    let deconv_code = operator_code(model, &op_deconv)?;
    if builtin_operator(&deconv_code) != BuiltinOperator::CUSTOM
        || deconv_code.custom_code() != Some(CUSTOM_DECONV_CODE)
    {
        return Err(Error(
            "expected custom Convolution2DTransposeBias operator before LOGISTIC".into(),
        ));
    }
    let deconv_in = op_deconv
        .inputs()
        .filter(|v| v.len() == 3)
        .ok_or_else(|| Error("unexpected Convolution2DTransposeBias inputs".into()))?;
    let deconv_out = op_deconv
        .outputs()
        .filter(|v| v.len() == 1)
        .ok_or_else(|| Error("unexpected Convolution2DTransposeBias outputs".into()))?;
    if deconv_out.get(0) != log_in.get(0) {
        return Err(Error(
            "deconv output does not feed trailing LOGISTIC".into(),
        ));
    }
    if let Some(custom_opts) = op_deconv.custom_options() {
        let raw = custom_opts.bytes();
        if raw.len() != CUSTOM_DECONV_OPTIONS_BYTES {
            return Err(Error(
                "unexpected Convolution2DTransposeBias options length".into(),
            ));
        }
        // MediaPipe TransposeConvBiasOptions: padding, stride_w, stride_h as LE i32.
        let padding = i32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
        let stride_w = i32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
        let stride_h = i32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
        if padding != SAME_PADDING || stride_w != DECONV_STRIDE || stride_h != DECONV_STRIDE {
            return Err(Error(
                "unsupported Convolution2DTransposeBias parameters".into(),
            ));
        }
    }

    let feat_idx = deconv_in.get(0);
    let feat_tensor = tensor_at(tensors, feat_idx)?;
    let feat_shape = tensor_shape(&feat_tensor)?;
    let expected_feat_h =
        i32::try_from(out_height / 2).map_err(|_| Error("feature height out of range".into()))?;
    let expected_feat_w =
        i32::try_from(out_width / 2).map_err(|_| Error("feature width out of range".into()))?;
    let expected_channels = i32::try_from(FEATURE_CHANNELS)
        .map_err(|_| Error("feature channel count out of range".into()))?;
    if feat_tensor.type_() != TensorType::FLOAT32
        || feat_shape != [1, expected_feat_h, expected_feat_w, expected_channels]
    {
        return Err(Error(
            "unexpected feature tensor shape or type before tail".into(),
        ));
    }

    Ok(TailDeconvSpec {
        feature_tensor: feat_idx,
        weight_dequant: deconv_in.get(1),
        bias_dequant: deconv_in.get(2),
    })
}

fn extract_tail_weights<'a>(
    model: &'a Model<'a>,
    tensors: flatbuffers::Vector<
        'a,
        flatbuffers::ForwardsUOffset<tract_tflite::tflite::Tensor<'a>>,
    >,
    ops: flatbuffers::Vector<'a, flatbuffers::ForwardsUOffset<Operator<'a>>>,
    spec: &TailDeconvSpec,
) -> Result<([f32; KERNEL_WEIGHT_COUNT], f32), Error> {
    let op_count = ops.len();
    let mut weight_src_idx = None;
    let mut bias_src_idx = None;
    for offset in [op_count - 4, op_count - 3] {
        let op_deq = ops.get(offset);
        let deq_code = operator_code(model, &op_deq)?;
        if builtin_operator(&deq_code) != BuiltinOperator::DEQUANTIZE {
            return Err(Error(
                "expected DEQUANTIZE operators feeding tail deconv".into(),
            ));
        }
        let deq_in = op_deq
            .inputs()
            .filter(|v| v.len() == 1)
            .ok_or_else(|| Error("unexpected DEQUANTIZE inputs".into()))?;
        let deq_out = op_deq
            .outputs()
            .filter(|v| v.len() == 1)
            .ok_or_else(|| Error("unexpected DEQUANTIZE outputs".into()))?;
        let out_t = deq_out.get(0);
        if out_t == spec.weight_dequant {
            weight_src_idx = Some(deq_in.get(0));
        } else if out_t == spec.bias_dequant {
            bias_src_idx = Some(deq_in.get(0));
        } else {
            return Err(Error(
                "tail DEQUANTIZE does not feed deconv kernel or bias".into(),
            ));
        }
    }

    let expected_channels = i32::try_from(FEATURE_CHANNELS)
        .map_err(|_| Error("feature channel count out of range".into()))?;
    let weight_tensor = tensor_at(
        tensors,
        weight_src_idx.ok_or_else(|| Error("missing deconv kernel DEQUANTIZE".into()))?,
    )?;
    let bias_tensor = tensor_at(
        tensors,
        bias_src_idx.ok_or_else(|| Error("missing deconv bias DEQUANTIZE".into()))?,
    )?;
    if tensor_shape(&weight_tensor)? != [1, 2, 2, expected_channels] {
        return Err(Error("unexpected deconv kernel shape".into()));
    }
    if tensor_shape(&bias_tensor)? != [1] {
        return Err(Error("unexpected deconv bias shape".into()));
    }

    let weight_bytes = f16_buffer_bytes(model, &weight_tensor, KERNEL_WEIGHT_COUNT)?;
    let bias_bytes = f16_buffer_bytes(model, &bias_tensor, 1)?;

    let mut weights = [0.0_f32; KERNEL_WEIGHT_COUNT];
    let (pairs, remainder) = weight_bytes.as_chunks::<2>();
    if !remainder.is_empty() || pairs.len() != KERNEL_WEIGHT_COUNT {
        return Err(Error("unexpected f16 kernel weight buffer size".into()));
    }
    for (slot, &pair) in weights.iter_mut().zip(pairs) {
        let value = f16_to_f32(u16::from_le_bytes(pair));
        if !value.is_finite() {
            return Err(Error("non-finite weight in tflite tail".into()));
        }
        *slot = value;
    }
    let bias = f16_to_f32(u16::from_le_bytes([bias_bytes[0], bias_bytes[1]]));
    if !bias.is_finite() {
        return Err(Error("non-finite bias in tflite tail".into()));
    }
    Ok((weights, bias))
}

fn rewrite_flatbuffer_tail(
    bytes: &[u8],
    ops_bytes: &[u8],
    outputs_bytes: &[u8],
    op_count: usize,
    old_out0: i32,
    new_out0: i32,
) -> Result<Vec<u8>, Error> {
    let base = bytes.as_ptr() as usize;
    let ops_data_off = (ops_bytes.as_ptr() as usize)
        .checked_sub(base)
        .filter(|&off| off >= 4 && off <= bytes.len())
        .ok_or_else(|| Error("operators vector offset out of bounds".into()))?;
    let ops_len_off = ops_data_off - 4;
    let out0_off = (outputs_bytes.as_ptr() as usize)
        .checked_sub(base)
        .filter(|&off| off + 4 <= bytes.len())
        .ok_or_else(|| Error("outputs vector offset out of bounds".into()))?;

    let expected_op_count =
        u32::try_from(op_count).map_err(|_| Error("operator count overflow".into()))?;
    let trimmed_op_count = u32::try_from(op_count - TAIL_OP_COUNT)
        .map_err(|_| Error("operator count overflow".into()))?;

    let mut patched_bytes = bytes.to_vec();
    let existing_ops_len = u32::from_le_bytes([
        patched_bytes[ops_len_off],
        patched_bytes[ops_len_off + 1],
        patched_bytes[ops_len_off + 2],
        patched_bytes[ops_len_off + 3],
    ]);
    let existing_out0 = i32::from_le_bytes([
        patched_bytes[out0_off],
        patched_bytes[out0_off + 1],
        patched_bytes[out0_off + 2],
        patched_bytes[out0_off + 3],
    ]);
    if existing_ops_len != expected_op_count || existing_out0 != old_out0 {
        return Err(Error("flatbuffer header verification mismatch".into()));
    }

    patched_bytes[ops_len_off..ops_len_off + 4].copy_from_slice(&trimmed_op_count.to_le_bytes());
    patched_bytes[out0_off..out0_off + 4].copy_from_slice(&new_out0.to_le_bytes());

    tract_tflite::tflite::root_as_model(&patched_bytes).map_err(|error| {
        Error(format!(
            "patched tflite flatbuffer failed verification: {error}"
        ))
    })?;
    Ok(patched_bytes)
}

fn patch_tail(bytes: &[u8]) -> Result<PatchedTail, Error> {
    let model = tract_tflite::tflite::root_as_model(bytes)
        .map_err(|error| Error(format!("invalid tflite flatbuffer: {error}")))?;
    let subgraphs = model
        .subgraphs()
        .ok_or_else(|| Error("tflite model missing subgraphs".into()))?;
    if subgraphs.len() != 1 {
        return Err(Error("expected single-subgraph tflite model".into()));
    }
    let sg = subgraphs.get(0);
    let tensors = sg
        .tensors()
        .ok_or_else(|| Error("tflite subgraph missing tensors".into()))?;
    let inputs = sg
        .inputs()
        .ok_or_else(|| Error("tflite subgraph missing inputs".into()))?;
    let outputs = sg
        .outputs()
        .ok_or_else(|| Error("tflite subgraph missing outputs".into()))?;
    let ops = sg
        .operators()
        .ok_or_else(|| Error("tflite subgraph missing operators".into()))?;

    if inputs.len() != 1 || outputs.len() != 1 || ops.len() <= TAIL_OP_COUNT {
        return Err(Error(
            "unexpected tflite subgraph IO or operator count".into(),
        ));
    }

    let in_tensor = tensor_at(tensors, inputs.get(0))?;
    let in_shape = tensor_shape(&in_tensor)?;
    if in_shape.len() != 4 || in_shape[0] != 1 || in_shape[3] != 3 {
        return Err(Error("expected NHWC RGB input tensor [1, H, W, 3]".into()));
    }
    let out_height =
        usize::try_from(in_shape[1]).map_err(|_| Error("invalid model input height".into()))?;
    let out_width =
        usize::try_from(in_shape[2]).map_err(|_| Error("invalid model input width".into()))?;
    if out_height == 0
        || out_width == 0
        || !out_height.is_multiple_of(2)
        || !out_width.is_multiple_of(2)
        || out_height > MAX_MODEL_SIDE
        || out_width > MAX_MODEL_SIDE
    {
        return Err(Error("unsupported tflite model input dimensions".into()));
    }

    let spec = validate_tail_deconv(&model, tensors, ops, outputs.get(0), out_width, out_height)?;
    let (weights, bias) = extract_tail_weights(&model, tensors, ops, &spec)?;
    let patched_bytes = rewrite_flatbuffer_tail(
        bytes,
        ops.bytes(),
        outputs.bytes(),
        ops.len(),
        outputs.get(0),
        spec.feature_tensor,
    )?;

    Ok(PatchedTail {
        patched_bytes,
        out_width,
        out_height,
        weights,
        bias,
    })
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "frame and model dimensions are <= 2048"
)]
fn resample_rgb_nhwc(
    rgba: &[u8],
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
    dst: &mut [f32],
) {
    let max_x = (src_w - 1) as f32;
    let max_y = (src_h - 1) as f32;
    let scale_x = src_w as f32 / dst_w as f32;
    let scale_y = src_h as f32 / dst_h as f32;
    let inv_255 = 1.0_f32 / 255.0_f32;

    for y in 0..dst_h {
        let sy = ((y as f32 + 0.5) * scale_y - 0.5).clamp(0.0, max_y);
        let y0 = libm::floorf(sy) as usize;
        let y1 = (y0 + 1).min(src_h - 1);
        let fy = sy - y0 as f32;
        let row0 = y0 * src_w;
        let row1 = y1 * src_w;

        for x in 0..dst_w {
            let sx = ((x as f32 + 0.5) * scale_x - 0.5).clamp(0.0, max_x);
            let x0 = libm::floorf(sx) as usize;
            let x1 = (x0 + 1).min(src_w - 1);
            let fx = sx - x0 as f32;

            let p00 = (row0 + x0) * 4;
            let p10 = (row0 + x1) * 4;
            let p01 = (row1 + x0) * 4;
            let p11 = (row1 + x1) * 4;
            let out_idx = (y * dst_w + x) * 3;

            for c in 0..3 {
                let top = f32::from(rgba[p00 + c])
                    + (f32::from(rgba[p10 + c]) - f32::from(rgba[p00 + c])) * fx;
                let bot = f32::from(rgba[p01 + c])
                    + (f32::from(rgba[p11 + c]) - f32::from(rgba[p01 + c])) * fx;
                dst[out_idx + c] = (top + (bot - top) * fy) * inv_255;
            }
        }
    }
}

fn apply_deconv_sigmoid(
    features: &[f32],
    feat_w: usize,
    feat_h: usize,
    weights: &[f32; KERNEL_WEIGHT_COUNT],
    bias: f32,
    out: &mut [f32],
) {
    let out_w = feat_w * 2;
    for fy in 0..feat_h {
        for fx in 0..feat_w {
            let feat_base = (fy * feat_w + fx) * FEATURE_CHANNELS;
            let feat = &features[feat_base..feat_base + FEATURE_CHANNELS];
            for ky in 0..KERNEL_SIDE {
                let out_row = (fy * KERNEL_SIDE + ky) * out_w + fx * KERNEL_SIDE;
                for kx in 0..KERNEL_SIDE {
                    let w_base = (ky * KERNEL_SIDE + kx) * FEATURE_CHANNELS;
                    let w = &weights[w_base..w_base + FEATURE_CHANNELS];
                    let mut acc = bias;
                    for c in 0..FEATURE_CHANNELS {
                        acc += feat[c] * w[c];
                    }
                    let clamped = acc.clamp(-LOGIT_CLAMP, LOGIT_CLAMP);
                    out[out_row + kx] = 1.0_f32 / (1.0_f32 + libm::expf(-clamped));
                }
            }
        }
    }
}

#[must_use]
pub(crate) fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits >> 15) << 31;
    let exp = u32::from((bits >> 10) & 0x1f);
    let frac = u32::from(bits & 0x03ff);
    let out_bits = match exp {
        0 if frac == 0 => sign,
        0 => {
            let shift = frac.leading_zeros() - 21;
            let mantissa = (frac << shift) & 0x03ff;
            let f32_exp = 127 - 14 - shift;
            sign | (f32_exp << 23) | (mantissa << 13)
        }
        0x1f if frac == 0 => sign | 0x7f80_0000,
        0x1f => sign | 0x7fc0_0000 | (frac << 13),
        _ => sign | ((exp + (127 - 15)) << 23) | (frac << 13),
    };
    f32::from_bits(out_bits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f16_to_f32_handles_normal_subnormal_zero_inf_and_nan() {
        assert_eq!(f16_to_f32(0x0000).to_bits(), 0.0_f32.to_bits());
        assert_eq!(f16_to_f32(0x8000).to_bits(), (-0.0_f32).to_bits());
        assert_eq!(f16_to_f32(0x3c00), 1.0);
        assert_eq!(f16_to_f32(0xbc00), -1.0);
        assert_eq!(f16_to_f32(0x3800), 0.5);
        assert_eq!(f16_to_f32(0x7bff), 65504.0);
        assert_eq!(f16_to_f32(0x0400), 2.0_f32.powi(-14));
        assert_eq!(f16_to_f32(0x0001), 2.0_f32.powi(-24));
        assert_eq!(f16_to_f32(0x8001), -(2.0_f32.powi(-24)));
        assert_eq!(f16_to_f32(0x03ff), 1023.0 / 1024.0 * 2.0_f32.powi(-14));
        assert!(f16_to_f32(0x7c00).is_infinite() && f16_to_f32(0x7c00).is_sign_positive());
        assert!(f16_to_f32(0xfc00).is_infinite() && f16_to_f32(0xfc00).is_sign_negative());
        assert!(f16_to_f32(0x7e00).is_nan());
        assert!(f16_to_f32(0x7c01).is_nan());
    }

    #[test]
    fn auto_selects_landscape_for_widescreen_and_square_for_portrait_or_square() {
        assert_eq!(
            select_variant(Quality::Auto, 1920, 1080),
            Variant::Landscape
        );
        assert_eq!(select_variant(Quality::Auto, 512, 288), Variant::Landscape);
        assert_eq!(select_variant(Quality::Auto, 400, 500), Variant::Square);
        assert_eq!(select_variant(Quality::Auto, 512, 512), Variant::Square);
        assert_eq!(select_variant(Quality::Auto, 500, 400), Variant::Square);
        assert_eq!(select_variant(Quality::Fast, 400, 500), Variant::Landscape);
        assert_eq!(
            select_variant(Quality::Balanced, 1920, 1080),
            Variant::Square
        );
    }

    #[test]
    fn malformed_tflite_bytes_are_rejected_without_panicking() {
        let cases: &[&[u8]] = &[
            &[],
            b"not a tflite model",
            &[0_u8; 64],
            &[0xff_u8; 256],
            b"\x10\x00\x00\x00TFL3\x00\x00\x00\x00\x00\x00\x00\x00",
        ];
        for bytes in cases {
            assert!(SelfieBackend::load(bytes, ModelDevice::Cpu, None).is_err());
        }
    }

    #[test]
    fn truncated_and_corrupted_real_model_is_rejected_without_panicking() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("resources")
            .join(PERSON_SQUARE_RESOURCE);
        let bytes = std::fs::read(path).expect("square model");
        for cut in [0, 8, 64, 1024, bytes.len() / 2, bytes.len() * 3 / 4] {
            assert!(
                SelfieBackend::load(&bytes[..cut], ModelDevice::Cpu, None).is_err(),
                "cut={cut}"
            );
        }
        let mut flipped = bytes.clone();
        for b in &mut flipped[..32] {
            *b ^= 0xff;
        }
        assert!(SelfieBackend::load(&flipped, ModelDevice::Cpu, None).is_err());
    }
}
