class FocusNoiseProcessor extends AudioWorkletProcessor {
  constructor() {
    super();
    this.preset = 'brown';
    this.targetPreset = 'brown';
    this.fade = 1.0;

    // Independent PRNG seeds (xorshift32) for L/R and mid
    this.seedL = 0x12345678;
    this.seedR = 0x9abcdef1;
    this.seedM = 0x55aa33cc;

    // Pink filter states (Paul Kellet) per channel
    this.pL = new Float64Array(7);
    this.pR = new Float64Array(7);

    // Brown leaky integrator states per channel
    this.bL = 0.0;
    this.bR = 0.0;

    // Warm/Rain smoothing & slow modulation phases
    this.wL = 0.0;
    this.wR = 0.0;
    this.hpPrevInL = 0.0;
    this.hpPrevOutL = 0.0;
    this.hpPrevInR = 0.0;
    this.hpPrevOutR = 0.0;

    this.phase1 = 0.0;
    this.phase2 = 1.7;
    this.phase3 = 3.9;

    this.port.onmessage = (e) => {
      if (e.data && typeof e.data.preset === 'string') {
        this.preset = e.data.preset;
      }
    };
  }

  _rand(which) {
    let x = which === 0 ? this.seedL : which === 1 ? this.seedR : this.seedM;
    x ^= x << 13;
    x ^= x >>> 17;
    x ^= x << 5;
    if (which === 0) this.seedL = x;
    else if (which === 1) this.seedR = x;
    else this.seedM = x;
    // Map uint32 to [-1, 1]
    return ((x >>> 0) / 2147483648.0) - 1.0;
  }

  _pinkSample(w, st) {
    st[0] = 0.99886 * st[0] + w * 0.0555179;
    st[1] = 0.99332 * st[1] + w * 0.0750759;
    st[2] = 0.96900 * st[2] + w * 0.1538520;
    st[3] = 0.86650 * st[3] + w * 0.3104856;
    st[4] = 0.55000 * st[4] + w * 0.5329522;
    st[5] = -0.7616 * st[5] - w * 0.0168980;
    const out = st[0] + st[1] + st[2] + st[3] + st[4] + st[5] + st[6] + w * 0.5362;
    st[6] = w * 0.115926;
    return out * 0.11;
  }

  process(inputs, outputs) {
    const output = outputs[0];
    if (!output || output.length === 0) return true;
    const outL = output[0];
    const outR = output[1] || output[0];
    const frames = outL.length;

    const sr = sampleRate || 48000;
    // Scale brown integration leak and 1-pole filters roughly to sampleRate
    const brownAlpha = Math.min(0.06, 882.0 / sr);
    const brownLeak = 1.0 - brownAlpha;
    const hpCoeff = 1.0 - (2.0 * Math.PI * 25.0) / sr;
    const warmLpCoeff = Math.min(0.85, (2.0 * Math.PI * 3200.0) / sr);
    const dt = 1.0 / sr;

    for (let i = 0; i < frames; i++) {
      // Slightly correlated stereo white noise (~25% center cohesion prevents ear fatigue)
      const wM = this._rand(2);
      const wL = 0.85 * this._rand(0) + 0.526 * wM;
      const wR = 0.85 * this._rand(1) + 0.526 * wM;

      const pinkL = this._pinkSample(wL, this.pL);
      const pinkR = this._pinkSample(wR, this.pR);

      this.bL = this.bL * brownLeak + wL * brownAlpha * 3.1;
      this.bR = this.bR * brownLeak + wR * brownAlpha * 3.1;

      let sL = 0.0;
      let sR = 0.0;

      if (this.preset === 'brown') {
        sL = this.bL * 0.85;
        sR = this.bR * 0.85;
      } else if (this.preset === 'pink') {
        sL = pinkL * 0.65;
        sR = pinkR * 0.65;
      } else if (this.preset === 'warm') {
        const mixL = 0.58 * this.bL + 0.42 * pinkL;
        const mixR = 0.58 * this.bR + 0.42 * pinkR;
        this.wL += warmLpCoeff * (mixL - this.wL);
        this.wR += warmLpCoeff * (mixR - this.wR);
        sL = this.wL * 0.82;
        sR = this.wR * 0.82;
      } else {
        // 'rain': non-periodic gentle breathing modulation over warm pink/brown blend
        this.phase1 += 2.0 * Math.PI * 0.073 * dt;
        this.phase2 += 2.0 * Math.PI * 0.131 * dt;
        this.phase3 += 2.0 * Math.PI * 0.211 * dt;
        if (this.phase1 > 6283.18) this.phase1 -= 6283.18;
        if (this.phase2 > 6283.18) this.phase2 -= 6283.18;
        if (this.phase3 > 6283.18) this.phase3 -= 6283.18;

        const mod = 0.88 + 0.06 * Math.sin(this.phase1) + 0.04 * Math.sin(this.phase2) + 0.02 * Math.sin(this.phase3);
        const mixL = 0.35 * this.bL + 0.65 * pinkL;
        const mixR = 0.35 * this.bR + 0.65 * pinkR;
        this.wL += warmLpCoeff * (mixL - this.wL);
        this.wR += warmLpCoeff * (mixR - this.wR);
        sL = this.wL * mod * 0.78;
        sR = this.wR * mod * 0.78;
      }

      // Gentle 25Hz DC-blocking high-pass
      const hpL = hpCoeff * (this.hpPrevOutL + sL - this.hpPrevInL);
      this.hpPrevInL = sL;
      this.hpPrevOutL = hpL;

      const hpR = hpCoeff * (this.hpPrevOutR + sR - this.hpPrevInR);
      this.hpPrevInR = sR;
      this.hpPrevOutR = hpR;

      // Soft safety clamp
      outL[i] = Math.max(-0.98, Math.min(0.98, hpL));
      outR[i] = Math.max(-0.98, Math.min(0.98, hpR));
    }
    return true;
  }
}

registerProcessor('focus-noise-processor', FocusNoiseProcessor);
