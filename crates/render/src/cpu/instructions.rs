// A function takes its caller's `target_feature` only when it is inlined, so every `run` is
// `#[inline(always)]`.
pub(crate) trait Loop {
    fn run(self);
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Instructions(Set);

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Set {
    Baseline,
    #[cfg(target_arch = "x86_64")]
    Avx2,
}

impl Instructions {
    pub(crate) const BASELINE: Self = Self(Set::Baseline);

    pub(crate) fn detected() -> Self {
        #[cfg(target_arch = "x86_64")]
        if std::arch::is_x86_feature_detected!("avx2") {
            return Self(Set::Avx2);
        }
        Self::BASELINE
    }

    #[inline]
    pub(crate) fn run(self, work: impl Loop) {
        match self.0 {
            Set::Baseline => work.run(),
            #[cfg(target_arch = "x86_64")]
            #[allow(unsafe_code)]
            Set::Avx2 => {
                // SAFETY: only `detected` makes `Set::Avx2`, after it found AVX2.
                unsafe { run_with_avx2(work) }
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn run_with_avx2(work: impl Loop) {
    work.run();
}
