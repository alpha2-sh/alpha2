pub(crate) fn bytes(samples: impl IntoIterator<Item = f32>) -> Vec<u8> {
    samples.into_iter().flat_map(f32::to_le_bytes).collect()
}

#[cfg(test)]
pub(crate) fn floats(bytes: &[u8]) -> Vec<f32> {
    let (samples, rest) = bytes.as_chunks();
    assert_eq!(rest, [0_u8; 0]);
    samples.iter().copied().map(f32::from_le_bytes).collect()
}
