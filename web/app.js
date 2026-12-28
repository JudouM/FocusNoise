(() => {
  const clientId = (crypto.randomUUID ? crypto.randomUUID() : String(Math.random()).slice(2));

  const state = {
    preset: 'brown',
    volume: 0.45,
    toneHz: 6500,
    timerMinutes: 0,
    fadeOutOnTimer: true,
    isPlaying: false,
    remainingSec: 0,
  };

  let audioCtx = null;
  let filterNode = null;
  let fadeGain = null;
  let masterGain = null;
  let workletNode = null;
  let timerInterval = null;
  let saveTimer = null;
  let playbackPending = false;
  let eventSource = null;
  let graphReady = false;
  let graphPromise = null;

  const statusDot = document.getElementById('statusDot');
  const statusText = document.getElementById('statusText');
  const playBtn = document.getElementById('playBtn');
  const playIcon = document.getElementById('playIcon');
  const playLabel = document.getElementById('playLabel');
  const volumeSlider = document.getElementById('volumeSlider');
  const volumeValue = document.getElementById('volumeValue');
  const toneSlider = document.getElementById('toneSlider');
  const toneValue = document.getElementById('toneValue');
  const timerDisplay = document.getElementById('timerDisplay');
  const presetCards = Array.from(document.querySelectorAll('.preset-card'));
  const timerBtns = Array.from(document.querySelectorAll('.timer-btn'));

  function sendHeartbeat() {
    fetch('/api/heartbeat', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ clientId }),
    }).catch(() => {});
  }
  sendHeartbeat();
  setInterval(sendHeartbeat, 2000);

  window.addEventListener('pagehide', () => {
    if (eventSource) {
      try { eventSource.close(); } catch {}
      eventSource = null;
    }
    const blob = new Blob([JSON.stringify({ clientId })], { type: 'application/json' });
    navigator.sendBeacon('/api/shutdown', blob);
  });

  function scheduleSaveSettings() {
    clearTimeout(saveTimer);
    saveTimer = setTimeout(() => {
      fetch('/api/settings', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          preset: state.preset,
          volume: state.volume,
          toneHz: state.toneHz,
          timerMinutes: state.timerMinutes,
          fadeOutOnTimer: state.fadeOutOnTimer,
        }),
      }).catch(() => {});
    }, 120);
  }

  function primeAudioContext() {
    if (!audioCtx) {
      const AudioContextCtor = window.AudioContext || window.webkitAudioContext;
      if (!AudioContextCtor) {
        throw new Error('このブラウザは Web Audio API に非対応です');
      }
      audioCtx = new AudioContextCtor({
        latencyHint: 'playback',
      });
    }
    if (audioCtx.state === 'suspended') {
      try {
        audioCtx.resume().catch(() => {});
      } catch {}
    }
    return audioCtx;
  }

  function unlockAudioContextIfNeeded() {
    if (audioCtx && audioCtx.state === 'suspended') {
      try {
        audioCtx.resume().catch(() => {});
      } catch {}
    }
  }

  async function tryResumeAudioContext(ctx, timeoutMs = 450) {
    if (ctx.state === 'running') {
      return true;
    }
    let timer = null;
    try {
      await Promise.race([
        ctx.resume().catch(() => {}),
        new Promise((resolve) => {
          timer = setTimeout(resolve, timeoutMs);
        }),
      ]);
    } finally {
      if (timer !== null) {
        clearTimeout(timer);
      }
    }
    return ctx.state === 'running';
  }

  async function ensureAudioGraph() {
    const ctx = audioCtx || primeAudioContext();

    if (!graphReady) {
      if (!graphPromise) {
        graphPromise = (async () => {
          try {
            await ctx.audioWorklet.addModule('/noise-worklet.js');

            filterNode = ctx.createBiquadFilter();
            filterNode.type = 'lowpass';
            filterNode.Q.value = 0.707;
            filterNode.frequency.value = state.toneHz;

            fadeGain = ctx.createGain();
            fadeGain.gain.value = 0.0;

            masterGain = ctx.createGain();
            masterGain.gain.value = state.volume * state.volume;

            filterNode.connect(fadeGain);
            fadeGain.connect(masterGain);
            masterGain.connect(ctx.destination);

            graphReady = true;
          } catch (err) {
            try { ctx.close(); } catch {}
            if (audioCtx === ctx) {
              audioCtx = null;
            }
            filterNode = null;
            fadeGain = null;
            masterGain = null;
            graphReady = false;
            graphPromise = null;
            throw err;
          }
        })();
      }
      await graphPromise;
    }

    const running = await tryResumeAudioContext(ctx, 450);
    if (!running) {
      throw new Error('自動再生がブロックされました（一度クリックして再生してください）');
    }
  }

  function stopWorkletImmediate() {
    if (workletNode) {
      try { workletNode.disconnect(); } catch {}
      workletNode = null;
    }
  }

  async function startPlayback() {
    await ensureAudioGraph();
    if (audioCtx.state !== 'running') {
      throw new Error('自動再生がブロックされました（一度クリックして再生してください）');
    }

    const now = audioCtx.currentTime;
    fadeGain.gain.cancelScheduledValues(now);
    fadeGain.gain.setValueAtTime(0.0, now);

    stopWorkletImmediate();

    workletNode = new AudioWorkletNode(audioCtx, 'focus-noise-processor', {
      numberOfInputs: 0,
      numberOfOutputs: 1,
      outputChannelCount: [2],
    });
    workletNode.port.postMessage({ preset: state.preset });
    workletNode.connect(filterNode);

    const fadeStart = audioCtx.currentTime;
    fadeGain.gain.setValueAtTime(0.0, fadeStart);
    fadeGain.gain.linearRampToValueAtTime(1.0, fadeStart + 0.04);

    state.isPlaying = true;
    startCountdownIfNeeded();
    updateUI();
  }

  function stopPlayback(fadeSec = 0.05) {
    if (!audioCtx || !fadeGain) {
      state.isPlaying = false;
      updateUI();
      return;
    }
    const now = audioCtx.currentTime;
    fadeGain.gain.cancelScheduledValues(now);
    fadeGain.gain.setValueAtTime(fadeGain.gain.value, now);
    fadeGain.gain.linearRampToValueAtTime(0.0, now + fadeSec);

    state.isPlaying = false;
    stopCountdown();
    updateUI();

    setTimeout(() => {
      if (!state.isPlaying) {
        stopWorkletImmediate();
      }
    }, Math.ceil(fadeSec * 1000) + 40);
  }

  function playGentleChime() {
    if (!audioCtx || !masterGain) return;
    const now = audioCtx.currentTime;
    const freqs = [523.25, 659.25];
    freqs.forEach((f, idx) => {
      const osc = audioCtx.createOscillator();
      const g = audioCtx.createGain();
      osc.type = 'sine';
      osc.frequency.value = f;
      const t = now + idx * 0.18;
      g.gain.setValueAtTime(0.0001, t);
      g.gain.exponentialRampToValueAtTime(0.18, t + 0.03);
      g.gain.exponentialRampToValueAtTime(0.0001, t + 0.9);
      osc.connect(g);
      g.connect(masterGain);
      osc.start(t);
      osc.stop(t + 0.95);
    });
  }

  function stopCountdown() {
    if (timerInterval) {
      clearInterval(timerInterval);
      timerInterval = null;
    }
  }

  function startCountdownIfNeeded() {
    stopCountdown();
    if (state.timerMinutes <= 0) {
      state.remainingSec = 0;
      renderTimer();
      return;
    }
    if (state.remainingSec <= 0) {
      state.remainingSec = state.timerMinutes * 60;
    }
    renderTimer();
    timerInterval = setInterval(() => {
      if (!state.isPlaying) return;
      state.remainingSec = Math.max(0, state.remainingSec - 1);
      renderTimer();
      if (state.remainingSec === 0) {
        stopCountdown();
        playGentleChime();
        stopPlayback(1.8);
      }
    }, 1000);
  }

  function renderTimer() {
    if (state.timerMinutes <= 0) {
      timerDisplay.textContent = 'OFF';
      return;
    }
    const sec = state.remainingSec > 0 ? state.remainingSec : state.timerMinutes * 60;
    const mm = String(Math.floor(sec / 60)).padStart(2, '0');
    const ss = String(sec % 60).padStart(2, '0');
    timerDisplay.textContent = `${mm}:${ss}`;
  }

  function applyVolume() {
    const pct = Math.round(state.volume * 100);
    volumeSlider.value = String(pct);
    volumeValue.textContent = `${pct}%`;
    if (audioCtx && masterGain) {
      const now = audioCtx.currentTime;
      const linear = state.volume * state.volume;
      masterGain.gain.setTargetAtTime(linear, now, 0.015);
    }
  }

  function applyTone() {
    toneSlider.value = String(Math.round(state.toneHz));
    toneValue.textContent = state.toneHz >= 1000
      ? `${(state.toneHz / 1000).toFixed(1)} kHz`
      : `${Math.round(state.toneHz)} Hz`;
    if (audioCtx && filterNode) {
      const now = audioCtx.currentTime;
      filterNode.frequency.setTargetAtTime(state.toneHz, now, 0.02);
    }
  }

  function updateUI() {
    presetCards.forEach((btn) => {
      btn.classList.toggle('active', btn.dataset.preset === state.preset);
    });

    timerBtns.forEach((btn) => {
      btn.classList.toggle('active', Number(btn.dataset.min) === state.timerMinutes);
    });

    statusDot.classList.toggle('playing', state.isPlaying);
    playBtn.classList.toggle('playing', state.isPlaying);
    playIcon.textContent = state.isPlaying ? '■' : '▶';
    playLabel.textContent = state.isPlaying ? '停止' : '再生';

    if (state.isPlaying) {
      const activeCard = presetCards.find((c) => c.dataset.preset === state.preset);
      const name = activeCard ? activeCard.querySelector('.preset-title').textContent : state.preset;
      statusText.textContent = `再生中 · ${name}（無限）`;
    } else {
      statusText.textContent = '停止中 · つなぎ目ゼロ無限ノイズ';
    }

    renderTimer();
  }

  presetCards.forEach((btn) => {
    btn.addEventListener('click', () => {
      state.preset = btn.dataset.preset;
      scheduleSaveSettings();
      if (state.isPlaying && workletNode) {
        workletNode.port.postMessage({ preset: state.preset });
      }
      updateUI();
    });
  });

  function togglePlayback() {
    if (playbackPending) return;
    if (state.isPlaying) {
      stopPlayback(0.05);
      return;
    }
    playbackPending = true;
    try {
      primeAudioContext();
    } catch (err) {
      console.error('[FocusNoise] playback failed:', err);
      statusText.textContent = err?.message || '再生エラー';
      playbackPending = false;
      return;
    }
    startPlayback()
      .catch((err) => {
        console.error('[FocusNoise] playback failed:', err);
        statusText.textContent = err?.message || '再生エラー';
      })
      .finally(() => {
        playbackPending = false;
      });
  }

  function connectEvents() {
    if (eventSource) {
      try { eventSource.close(); } catch {}
      eventSource = null;
    }
    eventSource = new EventSource('/api/events');
    eventSource.addEventListener('command', (ev) => {
      try {
        const payload = JSON.parse(ev.data);
        if (payload && payload.action === 'play-pause') {
          togglePlayback();
        }
      } catch {}
    });
  }

  playBtn.addEventListener('click', () => {
    togglePlayback();
  });

  volumeSlider.addEventListener('input', () => {
    state.volume = Number(volumeSlider.value) / 100;
    applyVolume();
    scheduleSaveSettings();
  });

  toneSlider.addEventListener('input', () => {
    state.toneHz = Number(toneSlider.value);
    applyTone();
    scheduleSaveSettings();
  });

  timerBtns.forEach((btn) => {
    btn.addEventListener('click', () => {
      state.timerMinutes = Number(btn.dataset.min);
      state.remainingSec = state.timerMinutes * 60;
      scheduleSaveSettings();
      if (state.isPlaying) {
        startCountdownIfNeeded();
      }
      updateUI();
    });
  });

  document.addEventListener('pointerdown', unlockAudioContextIfNeeded);

  window.addEventListener('keydown', (e) => {
    unlockAudioContextIfNeeded();
    if (e.code === 'Space' && document.activeElement?.tagName !== 'BUTTON') {
      e.preventDefault();
      playBtn.click();
    } else if (e.code === 'ArrowUp') {
      e.preventDefault();
      state.volume = Math.min(1.0, state.volume + 0.05);
      applyVolume();
      scheduleSaveSettings();
    } else if (e.code === 'ArrowDown') {
      e.preventDefault();
      state.volume = Math.max(0.0, state.volume - 0.05);
      applyVolume();
      scheduleSaveSettings();
    }
  });

  async function registerWindow() {
    const originalTitle = document.title || 'FocusNoise';
    const tag = `fn-${Math.random().toString(36).slice(2, 10).padEnd(8, '0')}`;
    document.title = `${originalTitle} [${tag}]`;
    try {
      await new Promise((resolve) => requestAnimationFrame(() => setTimeout(resolve, 40)));
      await fetch('/api/window/register', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ clientId, tag }),
      });
    } catch {} finally {
      document.title = originalTitle;
    }
  }

  async function init() {
    registerWindow();
    try {
      const res = await fetch('/api/settings');
      const s = await res.json();
      if (s.preset) state.preset = s.preset;
      if (typeof s.volume === 'number') state.volume = s.volume;
      if (typeof s.toneHz === 'number') state.toneHz = s.toneHz;
      if (typeof s.timerMinutes === 'number') state.timerMinutes = s.timerMinutes;
      if (typeof s.fadeOutOnTimer === 'boolean') state.fadeOutOnTimer = s.fadeOutOnTimer;
    } catch {}

    applyVolume();
    applyTone();
    updateUI();
    connectEvents();
  }

  init();
})();
