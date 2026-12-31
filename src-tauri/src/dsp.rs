use crate::settings::Preset;
use std::f64::consts::{FRAC_1_SQRT_2, TAU};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DspCommand {
    FadeIn { duration_sec: f32 },
    FadeOut { duration_sec: f32 },
    TriggerChime,
}

/// 2-pole Direct Form II Transposed lowpass biquad filter (f64 precision).
#[derive(Debug, Clone)]
struct BiquadLowpass {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1_l: f64,
    z2_l: f64,
    z1_r: f64,
    z2_r: f64,
    last_calc_hz: f64,
}

impl BiquadLowpass {
    fn new(sample_rate: f64, initial_hz: f64) -> Self {
        let mut f = Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1_l: 0.0,
            z2_l: 0.0,
            z1_r: 0.0,
            z2_r: 0.0,
            last_calc_hz: -1.0,
        };
        f.update_coeffs(sample_rate, initial_hz);
        f
    }

    #[inline]
    fn update_coeffs(&mut self, sample_rate: f64, hz: f64) {
        let max_hz = (sample_rate * 0.45).min(16_000.0);
        let f0 = hz.clamp(400.0, max_hz.max(400.0));
        if (f0 - self.last_calc_hz).abs() <= 0.5 && self.last_calc_hz > 0.0 {
            return;
        }
        self.last_calc_hz = f0;

        let omega = TAU * f0 / sample_rate;
        let cos_w = omega.cos();
        let sin_w = omega.sin();
        // Option A (owner approved): standard Butterworth Q = 1 / sqrt(2).
        let alpha = sin_w / (2.0 * FRAC_1_SQRT_2);
        let a0 = 1.0 + alpha;
        let inv_a0 = 1.0 / a0;

        self.b0 = ((1.0 - cos_w) * 0.5) * inv_a0;
        self.b1 = (1.0 - cos_w) * inv_a0;
        self.b2 = self.b0;
        self.a1 = (-2.0 * cos_w) * inv_a0;
        self.a2 = (1.0 - alpha) * inv_a0;
    }

    #[inline]
    fn process_stereo(&mut self, x_l: f64, x_r: f64) -> (f64, f64) {
        let mut y_l = self.b0 * x_l + self.z1_l;
        self.z1_l = self.b1 * x_l - self.a1 * y_l + self.z2_l;
        self.z2_l = self.b2 * x_l - self.a2 * y_l;
        if !y_l.is_finite() || !self.z1_l.is_finite() || !self.z2_l.is_finite() {
            self.z1_l = 0.0;
            self.z2_l = 0.0;
            y_l = 0.0;
        }

        let mut y_r = self.b0 * x_r + self.z1_r;
        self.z1_r = self.b1 * x_r - self.a1 * y_r + self.z2_r;
        self.z2_r = self.b2 * x_r - self.a2 * y_r;
        if !y_r.is_finite() || !self.z1_r.is_finite() || !self.z2_r.is_finite() {
            self.z1_r = 0.0;
            self.z2_r = 0.0;
            y_r = 0.0;
        }

        (y_l, y_r)
    }
}

#[derive(Debug, Clone)]
struct ChimeVoice {
    freq: f64,
    phase: f64,
    phase_inc: f64,
    sample_idx: u64,
    delay_samples: u64,
    attack_end: u64,
    decay_end: u64,
    tail_end: u64,
    env: f64,
    mul_attack: f64,
    mul_decay: f64,
    tail_step: f64,
    active: bool,
}

impl ChimeVoice {
    fn new(freq: f64, delay_sec: f64, sample_rate: f64) -> Self {
        let delay_samples = (delay_sec * sample_rate).round() as u64;
        let attack_samples = (0.03 * sample_rate).max(1.0);
        let decay_samples = (0.87 * sample_rate).max(1.0);
        let tail_samples = (0.05 * sample_rate).max(1.0);

        let attack_end = attack_samples.round() as u64;
        let decay_end = attack_end + decay_samples.round() as u64;
        let tail_end = decay_end + tail_samples.round() as u64;

        let start_level = 0.0001_f64;
        let peak_level = 0.18_f64;
        let mul_attack = (peak_level / start_level).powf(1.0 / attack_end.max(1) as f64);
        let mul_decay = (start_level / peak_level).powf(1.0 / (decay_end - attack_end).max(1) as f64);
        let tail_step = start_level / (tail_end - decay_end).max(1) as f64;

        Self {
            freq,
            phase: 0.0,
            phase_inc: TAU * freq / sample_rate,
            sample_idx: 0,
            delay_samples,
            attack_end,
            decay_end,
            tail_end,
            env: start_level,
            mul_attack,
            mul_decay,
            tail_step,
            active: false,
        }
    }

    fn trigger(&mut self) {
        self.phase = 0.0;
        self.sample_idx = 0;
        self.env = 0.0001;
        self.active = true;
    }

    #[inline]
    fn next_sample(&mut self) -> f64 {
        if !self.active {
            return 0.0;
        }
        let idx = self.sample_idx;
        self.sample_idx += 1;

        if idx < self.delay_samples {
            return 0.0;
        }
        let local = idx - self.delay_samples;
        if local >= self.tail_end {
            self.active = false;
            return 0.0;
        }

        let current_env = if local < self.attack_end {
            let e = self.env;
            self.env = (self.env * self.mul_attack).min(0.18);
            e
        } else if local < self.decay_end {
            let e = self.env;
            self.env = (self.env * self.mul_decay).max(0.0001);
            e
        } else {
            let e = self.env;
            self.env = (self.env - self.tail_step).max(0.0);
            e
        };

        let out = self.phase.sin() * current_env;
        self.phase += self.phase_inc;
        if self.phase >= TAU {
            self.phase -= TAU;
        }
        let _ = self.freq;
        out
    }
}

#[derive(Debug, Clone)]
pub struct FocusNoiseDsp {
    sample_rate: f64,
    dt: f64,
    brown_alpha: f64,
    brown_leak: f64,
    hp_coeff: f64,
    warm_lp_coeff: f64,
    tone_smooth_coeff: f64,
    vol_smooth_coeff: f64,
    xfade_total: u32,

    // Active & previous preset for 20ms click-free crossfades.
    preset: Preset,
    prev_preset: Preset,
    xfade_remaining: u32,

    // PRNG states (matching noise-worklet.js exactly).
    seed_l: u32,
    seed_r: u32,
    seed_m: u32,

    // Pink filter states (Paul Kellet 7-state).
    p_l: [f64; 7],
    p_r: [f64; 7],

    // Brown leaky integrator states.
    b_l: f64,
    b_r: f64,

    // Warm / Rain 1-pole LPF states.
    w_warm_l: f64,
    w_warm_r: f64,
    w_rain_l: f64,
    w_rain_r: f64,

    // Rain non-periodic modulation phases.
    phase1: f64,
    phase2: f64,
    phase3: f64,

    // 25Hz DC-blocking HPF states.
    hp_prev_in_l: f64,
    hp_prev_out_l: f64,
    hp_prev_in_r: f64,
    hp_prev_out_r: f64,

    // Biquad LPF + smoothed parameters.
    lpf: BiquadLowpass,
    current_tone_hz: f64,
    current_gain: f64,

    // Linear fade ramp state.
    current_fade: f64,
    target_fade: f64,
    fade_step: f64,

    // 2-voice gentle timer completion chime (bypasses fade_gain).
    chime: [ChimeVoice; 2],
}

impl FocusNoiseDsp {
    pub fn new(sample_rate: f64, initial_preset: Preset, initial_volume: f64, initial_tone_hz: f64) -> Self {
        let sr = if sample_rate.is_finite() && sample_rate > 1000.0 {
            sample_rate
        } else {
            48_000.0
        };
        let brown_alpha = (882.0 / sr).min(0.06);
        let warm_lp_coeff = (TAU * 3200.0 / sr).min(0.85);
        let hp_coeff = (1.0 - (TAU * 25.0) / sr).clamp(0.0, 0.9999);
        let tone_smooth_coeff = 1.0 - (-1.0 / (0.02 * sr)).exp();
        let vol_smooth_coeff = 1.0 - (-1.0 / (0.015 * sr)).exp();
        let xfade_total = (0.02 * sr).round().max(1.0) as u32;

        let clamped_tone = initial_tone_hz.clamp(400.0, 16_000.0);
        let clamped_vol = initial_volume.clamp(0.0, 1.0);

        Self {
            sample_rate: sr,
            dt: 1.0 / sr,
            brown_alpha,
            brown_leak: 1.0 - brown_alpha,
            hp_coeff,
            warm_lp_coeff,
            tone_smooth_coeff,
            vol_smooth_coeff,
            xfade_total,
            preset: initial_preset,
            prev_preset: initial_preset,
            xfade_remaining: 0,
            seed_l: 0x1234_5678,
            seed_r: 0x9abc_def1,
            seed_m: 0x55aa_33cc,
            p_l: [0.0; 7],
            p_r: [0.0; 7],
            b_l: 0.0,
            b_r: 0.0,
            w_warm_l: 0.0,
            w_warm_r: 0.0,
            w_rain_l: 0.0,
            w_rain_r: 0.0,
            phase1: 0.0,
            phase2: 1.7,
            phase3: 3.9,
            hp_prev_in_l: 0.0,
            hp_prev_out_l: 0.0,
            hp_prev_in_r: 0.0,
            hp_prev_out_r: 0.0,
            lpf: BiquadLowpass::new(sr, clamped_tone),
            current_tone_hz: clamped_tone,
            current_gain: clamped_vol * clamped_vol,
            current_fade: 0.0,
            target_fade: 0.0,
            fade_step: 0.0,
            chime: [
                ChimeVoice::new(523.25, 0.0, sr),
                ChimeVoice::new(659.25, 0.18, sr),
            ],
        }
    }

    #[inline]
    pub fn apply_command(&mut self, cmd: DspCommand) {
        match cmd {
            DspCommand::FadeIn { duration_sec } => {
                let dur = (duration_sec as f64).max(0.001);
                let samples = (dur * self.sample_rate).max(1.0);
                self.target_fade = 1.0;
                self.fade_step = (1.0 - self.current_fade) / samples;
            }
            DspCommand::FadeOut { duration_sec } => {
                let dur = (duration_sec as f64).max(0.001);
                let samples = (dur * self.sample_rate).max(1.0);
                self.target_fade = 0.0;
                self.fade_step = (0.0 - self.current_fade) / samples;
            }
            DspCommand::TriggerChime => {
                self.chime[0].trigger();
                self.chime[1].trigger();
            }
        }
    }

    #[inline]
    pub fn set_preset(&mut self, new_preset: Preset) {
        if new_preset != self.preset {
            self.prev_preset = self.preset;
            self.preset = new_preset;
            self.xfade_remaining = self.xfade_total;
        }
    }

    #[inline]
    pub fn is_audible(&self) -> bool {
        self.current_fade > 0.0
            || self.target_fade > 0.0
            || self.chime[0].active
            || self.chime[1].active
    }

    #[cfg(test)]
    #[inline]
    pub fn fade_gain(&self) -> f64 {
        self.current_fade
    }

    #[inline]
    fn next_rand(seed: &mut u32) -> f64 {
        let mut x = *seed;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        *seed = x;
        (x as f64 / 2_147_483_648.0) - 1.0
    }

    #[inline]
    fn pink_sample(w: f64, st: &mut [f64; 7]) -> f64 {
        st[0] = 0.99886 * st[0] + w * 0.0555179;
        st[1] = 0.99332 * st[1] + w * 0.0750759;
        st[2] = 0.96900 * st[2] + w * 0.1538520;
        st[3] = 0.86650 * st[3] + w * 0.3104856;
        st[4] = 0.55000 * st[4] + w * 0.5329522;
        st[5] = -0.7616 * st[5] - w * 0.0168980;
        let out = st[0] + st[1] + st[2] + st[3] + st[4] + st[5] + st[6] + w * 0.5362;
        st[6] = w * 0.115926;
        out * 0.11
    }

    #[inline]
    fn eval_preset(
        preset: Preset,
        b_l: f64,
        b_r: f64,
        pink_l: f64,
        pink_r: f64,
        w_warm_l: f64,
        w_warm_r: f64,
        w_rain_l: f64,
        w_rain_r: f64,
        rain_mod: f64,
    ) -> (f64, f64) {
        match preset {
            Preset::Brown => (b_l * 0.85, b_r * 0.85),
            Preset::Pink => (pink_l * 0.65, pink_r * 0.65),
            Preset::Warm => (w_warm_l * 0.82, w_warm_r * 0.82),
            Preset::Rain => (w_rain_l * rain_mod * 0.78, w_rain_r * rain_mod * 0.78),
        }
    }

    /// Generates one pre-filter stereo frame (matches noise-worklet.js output).
    #[inline]
    pub fn next_noise_frame(&mut self) -> (f64, f64) {
        let w_m = Self::next_rand(&mut self.seed_m);
        let w_l = 0.85 * Self::next_rand(&mut self.seed_l) + 0.526 * w_m;
        let w_r = 0.85 * Self::next_rand(&mut self.seed_r) + 0.526 * w_m;

        let pink_l = Self::pink_sample(w_l, &mut self.p_l);
        let pink_r = Self::pink_sample(w_r, &mut self.p_r);

        self.b_l = self.b_l * self.brown_leak + w_l * self.brown_alpha * 3.1;
        self.b_r = self.b_r * self.brown_leak + w_r * self.brown_alpha * 3.1;

        let warm_mix_l = 0.58 * self.b_l + 0.42 * pink_l;
        let warm_mix_r = 0.58 * self.b_r + 0.42 * pink_r;
        self.w_warm_l += self.warm_lp_coeff * (warm_mix_l - self.w_warm_l);
        self.w_warm_r += self.warm_lp_coeff * (warm_mix_r - self.w_warm_r);

        let rain_mix_l = 0.35 * self.b_l + 0.65 * pink_l;
        let rain_mix_r = 0.35 * self.b_r + 0.65 * pink_r;
        self.w_rain_l += self.warm_lp_coeff * (rain_mix_l - self.w_rain_l);
        self.w_rain_r += self.warm_lp_coeff * (rain_mix_r - self.w_rain_r);

        let rain_mod = if self.preset == Preset::Rain
            || (self.xfade_remaining > 0 && self.prev_preset == Preset::Rain)
        {
            self.phase1 += TAU * 0.073 * self.dt;
            self.phase2 += TAU * 0.131 * self.dt;
            self.phase3 += TAU * 0.211 * self.dt;
            if self.phase1 >= TAU {
                self.phase1 -= TAU;
            }
            if self.phase2 >= TAU {
                self.phase2 -= TAU;
            }
            if self.phase3 >= TAU {
                self.phase3 -= TAU;
            }
            0.88 + 0.06 * self.phase1.sin()
                + 0.04 * self.phase2.sin()
                + 0.02 * self.phase3.sin()
        } else {
            1.0
        };

        let (s_l, s_r) = if self.xfade_remaining > 0 {
            let new_l_r = Self::eval_preset(
                self.preset,
                self.b_l,
                self.b_r,
                pink_l,
                pink_r,
                self.w_warm_l,
                self.w_warm_r,
                self.w_rain_l,
                self.w_rain_r,
                rain_mod,
            );
            let old_l_r = Self::eval_preset(
                self.prev_preset,
                self.b_l,
                self.b_r,
                pink_l,
                pink_r,
                self.w_warm_l,
                self.w_warm_r,
                self.w_rain_l,
                self.w_rain_r,
                rain_mod,
            );
            let alpha = 1.0 - (self.xfade_remaining as f64 / self.xfade_total as f64);
            self.xfade_remaining -= 1;
            (
                old_l_r.0 * (1.0 - alpha) + new_l_r.0 * alpha,
                old_l_r.1 * (1.0 - alpha) + new_l_r.1 * alpha,
            )
        } else {
            Self::eval_preset(
                self.preset,
                self.b_l,
                self.b_r,
                pink_l,
                pink_r,
                self.w_warm_l,
                self.w_warm_r,
                self.w_rain_l,
                self.w_rain_r,
                rain_mod,
            )
        };

        // 25Hz DC-blocking 1-pole HPF.
        let hp_l = self.hp_coeff * (self.hp_prev_out_l + s_l - self.hp_prev_in_l);
        self.hp_prev_in_l = s_l;
        self.hp_prev_out_l = hp_l;

        let hp_r = self.hp_coeff * (self.hp_prev_out_r + s_r - self.hp_prev_in_r);
        self.hp_prev_in_r = s_r;
        self.hp_prev_out_r = hp_r;

        (hp_l.clamp(-0.98, 0.98), hp_r.clamp(-0.98, 0.98))
    }

    #[inline]
    pub fn next_frame(&mut self, preset: Preset, volume: f64, tone_hz: f64) -> (f32, f32) {
        self.set_preset(preset);

        // Parameter smoothing.
        let target_tone = tone_hz.clamp(400.0, 16_000.0);
        self.current_tone_hz += (target_tone - self.current_tone_hz) * self.tone_smooth_coeff;
        self.lpf.update_coeffs(self.sample_rate, self.current_tone_hz);

        let clamped_vol = volume.clamp(0.0, 1.0);
        let target_gain = clamped_vol * clamped_vol;
        self.current_gain += (target_gain - self.current_gain) * self.vol_smooth_coeff;

        // Advance linear fade ramp.
        if self.fade_step > 0.0 {
            self.current_fade += self.fade_step;
            if self.current_fade >= self.target_fade {
                self.current_fade = self.target_fade;
                self.fade_step = 0.0;
            }
        } else if self.fade_step < 0.0 {
            self.current_fade += self.fade_step;
            if self.current_fade <= self.target_fade {
                self.current_fade = self.target_fade;
                self.fade_step = 0.0;
            }
        }

        // Only advance noise generator while noise gain is active (saves CPU during silent tail).
        let (noise_l, noise_r) = if self.current_fade > 0.0 || self.target_fade > 0.0 {
            let (pre_l, pre_r) = self.next_noise_frame();
            let (filt_l, filt_r) = self.lpf.process_stereo(pre_l, pre_r);
            (filt_l * self.current_fade, filt_r * self.current_fade)
        } else {
            (0.0, 0.0)
        };

        // Chime bypasses fade_gain so it rings clearly while noise fades out.
        let chime = self.chime[0].next_sample() + self.chime[1].next_sample();

        let out_l = ((noise_l + chime) * self.current_gain).clamp(-1.0, 1.0);
        let out_r = ((noise_r + chime) * self.current_gain).clamp(-1.0, 1.0);

        let l = if out_l.is_finite() { out_l as f32 } else { 0.0 };
        let r = if out_r.is_finite() { out_r as f32 } else { 0.0 };
        (l, r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn js_reference_next_rand(seed: &mut u32) -> f64 {
        let mut x = *seed;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        *seed = x;
        (x as f64 / 2_147_483_648.0) - 1.0
    }

    #[test]
    fn xorshift32_matches_js_first_10_values() {
        let mut seed_rust = 0x1234_5678_u32;
        let mut seed_js = 0x1234_5678_u32;
        for _ in 0..10 {
            let r = FocusNoiseDsp::next_rand(&mut seed_rust);
            let j = js_reference_next_rand(&mut seed_js);
            assert!((r - j).abs() < 1e-15);
            assert!(r >= -1.0 && r < 1.0);
        }
        // Known first JS values for seed 0x12345678:
        let mut s = 0x1234_5678_u32;
        let v0 = FocusNoiseDsp::next_rand(&mut s);
        let expected_u32_0 = {
            let mut x = 0x1234_5678_u32;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x
        };
        assert_eq!(s, expected_u32_0);
        assert!((v0 - ((expected_u32_0 as f64 / 2_147_483_648.0) - 1.0)).abs() < 1e-15);
    }

    #[test]
    fn preset_noise_parity_with_js_formula() {
        let sr = 48_000.0;
        let brown_alpha = (882.0_f64 / sr).min(0.06);
        let brown_leak = 1.0 - brown_alpha;
        let hp_coeff = 1.0 - (TAU * 25.0) / sr;
        let warm_lp_coeff = (TAU * 3200.0 / sr).min(0.85);
        let dt = 1.0 / sr;

        for preset in [Preset::Brown, Preset::Pink, Preset::Warm, Preset::Rain] {
            let mut dsp = FocusNoiseDsp::new(sr, preset, 1.0, 6500.0);

            let mut seed_l = 0x1234_5678_u32;
            let mut seed_r = 0x9abc_def1_u32;
            let mut seed_m = 0x55aa_33cc_u32;
            let mut p_l = [0.0_f64; 7];
            let mut p_r = [0.0_f64; 7];
            let mut b_l = 0.0_f64;
            let mut b_r = 0.0_f64;
            let mut w_l = 0.0_f64;
            let mut w_r = 0.0_f64;
            let mut hp_in_l = 0.0_f64;
            let mut hp_out_l = 0.0_f64;
            let mut hp_in_r = 0.0_f64;
            let mut hp_out_r = 0.0_f64;
            let mut phase1 = 0.0_f64;
            let mut phase2 = 1.7_f64;
            let mut phase3 = 3.9_f64;

            for i in 0..256 {
                let (rl, rr) = dsp.next_noise_frame();

                let wm = js_reference_next_rand(&mut seed_m);
                let wl = 0.85 * js_reference_next_rand(&mut seed_l) + 0.526 * wm;
                let wr = 0.85 * js_reference_next_rand(&mut seed_r) + 0.526 * wm;

                let pink_l = FocusNoiseDsp::pink_sample(wl, &mut p_l);
                let pink_r = FocusNoiseDsp::pink_sample(wr, &mut p_r);
                b_l = b_l * brown_leak + wl * brown_alpha * 3.1;
                b_r = b_r * brown_leak + wr * brown_alpha * 3.1;

                let (sl, sr_val) = match preset {
                    Preset::Brown => (b_l * 0.85, b_r * 0.85),
                    Preset::Pink => (pink_l * 0.65, pink_r * 0.65),
                    Preset::Warm => {
                        w_l += warm_lp_coeff * ((0.58 * b_l + 0.42 * pink_l) - w_l);
                        w_r += warm_lp_coeff * ((0.58 * b_r + 0.42 * pink_r) - w_r);
                        (w_l * 0.82, w_r * 0.82)
                    }
                    Preset::Rain => {
                        phase1 += TAU * 0.073 * dt;
                        phase2 += TAU * 0.131 * dt;
                        phase3 += TAU * 0.211 * dt;
                        let mod_v = 0.88
                            + 0.06 * phase1.sin()
                            + 0.04 * phase2.sin()
                            + 0.02 * phase3.sin();
                        w_l += warm_lp_coeff * ((0.35 * b_l + 0.65 * pink_l) - w_l);
                        w_r += warm_lp_coeff * ((0.35 * b_r + 0.65 * pink_r) - w_r);
                        (w_l * mod_v * 0.78, w_r * mod_v * 0.78)
                    }
                };

                let hl = hp_coeff * (hp_out_l + sl - hp_in_l);
                hp_in_l = sl;
                hp_out_l = hl;
                let hr = hp_coeff * (hp_out_r + sr_val - hp_in_r);
                hp_in_r = sr_val;
                hp_out_r = hr;

                assert!(
                    (rl - hl.clamp(-0.98, 0.98)).abs() < 1e-12,
                    "preset {:?} sample {} L mismatch: {} vs {}",
                    preset,
                    i,
                    rl,
                    hl
                );
                assert!(
                    (rr - hr.clamp(-0.98, 0.98)).abs() < 1e-12,
                    "preset {:?} sample {} R mismatch: {} vs {}",
                    preset,
                    i,
                    rr,
                    hr
                );
            }
        }
    }

    #[test]
    fn matches_actual_noise_worklet_js_first_4_samples() {
        let cases: &[(Preset, [f32; 4], [f32; 4])] = &[
            (
                Preset::Brown,
                [-0.0019994306, -0.05022528, -0.067471206, -0.08235643],
                [-0.030956225, -0.006769117, -0.033560704, -0.08811509],
            ),
            (
                Preset::Pink,
                [-0.004863478, -0.12025966, -0.11527553, -0.1138533],
                [-0.0752989, 0.013104563, -0.061738506, -0.17571254],
            ),
            (
                Preset::Warm,
                [-0.001548024, -0.039361745, -0.06427193, -0.08192083],
                [-0.023967315, -0.012605976, -0.028893724, -0.076440625],
            ),
            (
                Preset::Rain,
                [-0.0016831964, -0.04269439, -0.0671535, -0.0827604],
                [-0.026060123, -0.012090331, -0.02938983, -0.079826355],
            ),
        ];

        for &(preset, exp_l, exp_r) in cases {
            let mut dsp = FocusNoiseDsp::new(48_000.0, preset, 1.0, 6500.0);
            for i in 0..4 {
                let (l, r) = dsp.next_noise_frame();
                assert!(
                    (l as f32 - exp_l[i]).abs() < 1e-6,
                    "{preset:?}[{i}] L: {} vs {}",
                    l,
                    exp_l[i]
                );
                assert!(
                    (r as f32 - exp_r[i]).abs() < 1e-6,
                    "{preset:?}[{i}] R: {} vs {}",
                    r,
                    exp_r[i]
                );
            }
        }
    }

    #[test]
    fn numerical_stability_across_sample_rates_and_extremes() {
        let rates = [16_000.0, 44_100.0, 48_000.0, 96_000.0, 192_000.0];
        let presets = [Preset::Brown, Preset::Pink, Preset::Warm, Preset::Rain];
        let params = [(400.0, 1.0), (16_000.0, 1.0), (6500.0, 0.0)];

        for &sr in &rates {
            for &preset in &presets {
                for &(tone, vol) in &params {
                    let mut dsp = FocusNoiseDsp::new(sr, preset, vol, tone);
                    dsp.apply_command(DspCommand::FadeIn { duration_sec: 0.04 });
                    let frames = (sr * 0.5) as usize;
                    for _ in 0..frames {
                        let (l, r) = dsp.next_frame(preset, vol, tone);
                        assert!(l.is_finite() && r.is_finite());
                        assert!((-1.0..=1.0).contains(&l) && (-1.0..=1.0).contains(&r));
                    }
                }
            }
        }
    }

    #[test]
    fn spectrum_and_lowpass_attenuation_characteristics() {
        let sr = 48_000.0;
        let frames = 48_000;

        // First-difference RMS approximates high-frequency energy.
        let measure_hf_ratio = |preset: Preset, tone_hz: f64| -> f64 {
            let mut dsp = FocusNoiseDsp::new(sr, preset, 1.0, tone_hz);
            dsp.apply_command(DspCommand::FadeIn { duration_sec: 0.01 });
            let mut prev = 0.0_f64;
            let mut total_e = 0.0_f64;
            let mut diff_e = 0.0_f64;
            for i in 0..frames {
                let (l, _) = dsp.next_frame(preset, 1.0, tone_hz);
                let x = l as f64;
                if i > 4800 {
                    total_e += x * x;
                    let d = x - prev;
                    diff_e += d * d;
                }
                prev = x;
            }
            (diff_e / total_e.max(1e-12)).sqrt()
        };

        let brown_hf = measure_hf_ratio(Preset::Brown, 16_000.0);
        let warm_hf = measure_hf_ratio(Preset::Warm, 16_000.0);
        let pink_hf = measure_hf_ratio(Preset::Pink, 16_000.0);
        assert!(
            brown_hf < warm_hf && warm_hf < pink_hf,
            "expected brown < warm < pink HF ratio, got brown={brown_hf:.4}, warm={warm_hf:.4}, pink={pink_hf:.4}"
        );

        // Verify Biquad lowpass at 400Hz strongly attenuates a 4kHz sine wave.
        let mut lpf = BiquadLowpass::new(sr, 400.0);
        let mut out_e = 0.0_f64;
        let mut in_e = 0.0_f64;
        for i in 0..24_000 {
            let x = (TAU * 4000.0 * i as f64 / sr).sin();
            let (y, _) = lpf.process_stereo(x, x);
            if i > 4800 {
                in_e += x * x;
                out_e += y * y;
            }
        }
        let atten_db = 10.0 * (out_e / in_e).log10();
        assert!(
            atten_db < -30.0,
            "expected >30dB attenuation at 4kHz for 400Hz LPF, got {atten_db:.2} dB"
        );
    }

    #[test]
    fn fade_and_chime_envelopes_behave_accurately() {
        let sr = 48_000.0;
        let mut dsp = FocusNoiseDsp::new(sr, Preset::Brown, 1.0, 6500.0);

        // Fade in 0.04s should monotonically climb from 0 to 1.
        dsp.apply_command(DspCommand::FadeIn { duration_sec: 0.04 });
        let mut prev_fade = dsp.fade_gain();
        for _ in 0..(0.04 * sr) as usize {
            let _ = dsp.next_frame(Preset::Brown, 1.0, 6500.0);
            assert!(dsp.fade_gain() >= prev_fade);
            prev_fade = dsp.fade_gain();
        }
        assert!((dsp.fade_gain() - 1.0).abs() < 1e-6);

        // Fade out 1.8s should end silent.
        dsp.apply_command(DspCommand::FadeOut { duration_sec: 1.8 });
        for _ in 0..((1.8 * sr) as usize + 10) {
            let _ = dsp.next_frame(Preset::Brown, 1.0, 6500.0);
        }
        assert_eq!(dsp.fade_gain(), 0.0);
        assert!(!dsp.is_audible());

        // Chime should bypass fade_gain, peak around both voice attacks, and finish silent after 1.15s.
        dsp.apply_command(DspCommand::TriggerChime);
        assert!(dsp.is_audible());
        let mut max_early = 0.0_f32;
        let mut max_second = 0.0_f32;
        let mut max_after = 0.0_f32;
        let total = (1.2 * sr) as usize;
        for i in 0..total {
            let (l, r) = dsp.next_frame(Preset::Brown, 1.0, 6500.0);
            let a = l.abs().max(r.abs());
            let t = i as f64 / sr;
            if (0.02..0.06).contains(&t) {
                max_early = max_early.max(a);
            } else if (0.20..0.24).contains(&t) {
                max_second = max_second.max(a);
            } else if t > 1.15 {
                max_after = max_after.max(a);
            }
        }
        assert!(max_early > 0.1, "expected first chime peak, got {max_early}");
        assert!(max_second > 0.1, "expected second chime peak, got {max_second}");
        assert_eq!(max_after, 0.0, "expected chime silent after 1.15s");
        assert!(!dsp.is_audible());
    }
}
