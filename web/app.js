(() => {
  const { invoke } = window.__TAURI__.core;
  const { listen } = window.__TAURI__.event;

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

  let state = {
    preset: 'brown',
    volume: 0.45,
    toneHz: 6500,
    timerMinutes: 0,
    fadeOutOnTimer: true,
    isPlaying: false,
    remainingSec: 0,
    audioDeviceName: null,
    lastError: null,
    revision: 0,
  };
  let lastRevision = 0;

  function formatTone(hz) {
    return hz >= 1000
      ? `${(hz / 1000).toFixed(1)} kHz`
      : `${Math.round(hz)} Hz`;
  }

  function renderTimer() {
    if (state.timerMinutes <= 0) {
      timerDisplay.textContent = 'OFF';
      return;
    }
    const sec = state.isPlaying || state.remainingSec > 0
      ? state.remainingSec
      : state.timerMinutes * 60;
    const mm = String(Math.floor(sec / 60)).padStart(2, '0');
    const ss = String(sec % 60).padStart(2, '0');
    timerDisplay.textContent = `${mm}:${ss}`;
  }

  function render() {
    presetCards.forEach((btn) => {
      btn.classList.toggle('active', btn.dataset.preset === state.preset);
    });

    timerBtns.forEach((btn) => {
      btn.classList.toggle('active', Number(btn.dataset.min) === state.timerMinutes);
    });

    const pct = Math.round(state.volume * 100);
    volumeSlider.value = String(pct);
    volumeValue.textContent = `${pct}%`;

    const tone = Math.round(state.toneHz);
    toneSlider.value = String(tone);
    toneValue.textContent = formatTone(tone);

    statusDot.classList.toggle('playing', state.isPlaying);
    playBtn.classList.toggle('playing', state.isPlaying);
    playIcon.textContent = state.isPlaying ? '■' : '▶';
    playLabel.textContent = state.isPlaying ? '停止' : '再生';

    if (state.lastError) {
      statusText.textContent = state.lastError;
      statusText.classList.add('error');
    } else {
      statusText.classList.remove('error');
      if (state.isPlaying) {
        const activeCard = presetCards.find((c) => c.dataset.preset === state.preset);
        const name = activeCard
          ? activeCard.querySelector('.preset-title').textContent
          : state.preset;
        statusText.textContent = `再生中 · ${name}（無限）`;
      } else {
        statusText.textContent = '停止中 · つなぎ目ゼロ無限ノイズ';
      }
    }

    renderTimer();
  }

  function applySnapshot(snap) {
    if (!snap || typeof snap !== 'object') return;
    if (typeof snap.revision === 'number' && snap.revision < lastRevision) {
      return;
    }
    if (typeof snap.revision === 'number') {
      lastRevision = snap.revision;
    }
    state = snap;
    render();
  }

  async function callCommand(name, args) {
    try {
      const snap = args ? await invoke(name, args) : await invoke(name);
      applySnapshot(snap);
    } catch (err) {
      console.error(`[FocusNoise] ${name} failed:`, err);
      statusText.textContent = err?.message || String(err) || 'コマンド実行エラー';
      statusText.classList.add('error');
    }
  }

  presetCards.forEach((btn) => {
    btn.addEventListener('click', () => {
      callCommand('set_preset', { preset: btn.dataset.preset });
    });
  });

  playBtn.addEventListener('click', () => {
    callCommand('toggle_playback');
  });

  volumeSlider.addEventListener('input', () => {
    const vol = Number(volumeSlider.value) / 100;
    volumeValue.textContent = `${Math.round(vol * 100)}%`;
    callCommand('set_volume', { volume: vol });
  });

  toneSlider.addEventListener('input', () => {
    const toneHz = Number(toneSlider.value);
    toneValue.textContent = formatTone(toneHz);
    callCommand('set_tone_hz', { toneHz });
  });

  timerBtns.forEach((btn) => {
    btn.addEventListener('click', () => {
      callCommand('set_timer_minutes', { minutes: Number(btn.dataset.min) });
    });
  });

  window.addEventListener('keydown', (e) => {
    if (e.code === 'Space' && document.activeElement?.tagName !== 'BUTTON') {
      e.preventDefault();
      callCommand('toggle_playback');
    } else if (e.code === 'ArrowUp') {
      e.preventDefault();
      const next = Math.min(1.0, state.volume + 0.05);
      callCommand('set_volume', { volume: next });
    } else if (e.code === 'ArrowDown') {
      e.preventDefault();
      const next = Math.max(0.0, state.volume - 0.05);
      callCommand('set_volume', { volume: next });
    }
  });

  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'visible') {
      callCommand('get_state');
    }
  });

  async function init() {
    await listen('focusnoise://state-changed', (ev) => {
      applySnapshot(ev.payload);
    });
    await callCommand('get_state');
  }

  init();
})();
