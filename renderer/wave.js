// Vox — 5th-Dimension Colorless Spacetime Refraction Wave Bridge & Fallback
//
// On macOS (`dimensional_wave === true`), 100% of the visual is rendered by
// Vox's native WindowServer `CABackdropLayer` + `CAMeshTransform` engine
// (`wave_glass.rs`), bending the live desktop/code/wallpaper behind the window
// with ZERO color and ZERO water-drop meniscus rim. The HTML canvas stays
// hidden and uncomposited.
//
// On non-macOS or preview hosts lacking `CABackdropLayer`, a subtle colorless
// dimensional horizon shimmer renders the exact same horizontal wave envelope.

(function () {
  'use strict'

  const invoke = window.__TAURI__?.core?.invoke

  const VERT_SRC = `#version 300 es
precision highp float;
const vec2 POS[3] = vec2[3](
  vec2(-1.0, -1.0),
  vec2( 3.0, -1.0),
  vec2(-1.0,  3.0)
);
out vec2 vUv;
void main() {
  vec2 p = POS[gl_VertexID];
  vUv = p;
  gl_Position = vec4(p, 0.0, 1.0);
}
`

  // Subtle colorless dimensional horizon fallback (ONLY used when native
  // WindowServer CABackdropLayer + CAMeshTransform is unavailable).
  const FRAG_SRC = `#version 300 es
precision highp float;

in vec2 vUv;
out vec4 fragColor;

uniform vec2  uRes;
uniform float uTime;
uniform float uOpen;
uniform float uClosing;
uniform float uEnergy;
uniform float uPresence;
uniform float uLow;
uniform float uMid;
uniform float uHigh;

void main() {
  if (uOpen <= 0.002 || uPresence <= 0.002) {
    fragColor = vec4(0.0);
    return;
  }

  float aspect = uRes.x / max(uRes.y, 1.0);
  vec2 p = vec2(vUv.x * aspect, vUv.y);

  float openEase = (uClosing < 0.5)
    ? (1.0 - pow(1.0 - clamp(uOpen, 0.0, 1.0), 2.45))
    : pow(clamp(uOpen, 0.0, 1.0), 0.76);
  float halfSpan = 1.38 * (0.48 + 0.52 * uPresence) * (0.10 + 0.90 * openEase);
  if (abs(p.x) > halfSpan * 1.04) {
    fragColor = vec4(0.0);
    return;
  }

  float nx = clamp(p.x / max(halfSpan, 0.001), -1.0, 1.0);
  float anx = abs(nx);
  float delay = anx * (uClosing < 0.5 ? 0.44 : 0.48);
  float localOpen = smoothstep(delay, delay + (1.0 - delay), uOpen);
  float envX = pow(max(0.0, 1.0 - nx * nx), 1.32) * exp(-nx * nx * 0.25);

  float bandDrive = uLow * exp(-nx * nx * 3.4)
    + uMid * exp(-pow(anx - 0.42, 2.0) * 8.0) * 0.95
    + uHigh * exp(-pow(anx - 0.72, 2.0) * 10.5) * 0.85;

  float y0 = (0.14 * sin(nx * 2.5 * 3.14159265 - uTime * 2.65)
    + 0.05 * sin(nx * 5.2 * 3.14159265 + uTime * 3.8) * (0.4 + 0.6 * uHigh)) * envX;
  float d = abs(p.y - y0);
  float halo = exp(-pow(d / (0.045 + 0.055 * uEnergy + 0.035 * bandDrive), 2.0));
  float shear = exp(-pow(d / 0.012, 2.0)) * 0.42;
  float alpha = clamp((halo * 0.14 + shear) * envX * localOpen * sqrt(uPresence), 0.0, 0.24);

  fragColor = vec4(vec3(1.0) * alpha, alpha);
}
`

  const ACTIVE_STATES = new Set([
    'active',
    'listening',
    'thinking',
    'speaking',
    'announcing',
    'boot',
    'dictating',
    'dictation-processing',
  ])

  function compileShader(gl, type, src) {
    const sh = gl.createShader(type)
    gl.shaderSource(sh, src)
    gl.compileShader(sh)
    if (!gl.getShaderParameter(sh, gl.COMPILE_STATUS)) {
      const err = gl.getShaderInfoLog(sh)
      gl.deleteShader(sh)
      throw new Error('Shader compile failed: ' + err)
    }
    return sh
  }

  function createProgram(gl) {
    const vs = compileShader(gl, gl.VERTEX_SHADER, VERT_SRC)
    const fs = compileShader(gl, gl.FRAGMENT_SHADER, FRAG_SRC)
    const prog = gl.createProgram()
    gl.attachShader(prog, vs)
    gl.attachShader(prog, fs)
    gl.linkProgram(prog)
    gl.deleteShader(vs)
    gl.deleteShader(fs)
    if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) {
      const err = gl.getProgramInfoLog(prog)
      gl.deleteProgram(prog)
      throw new Error('Program link failed: ' + err)
    }
    return prog
  }

  const VoxWave = {
    canvas: null,
    nativeLiquidGlass: true, // Default true on macOS 26+; verified asynchronously via glass_info
    state: 'idle',
    panelsOpen: false,
    lastAudioSentAt: 0,
    hadLiveAudio: false,

    // Fallback-only state (pre-macOS 26)
    gl: null,
    prog: null,
    vao: null,
    u: {},
    raf: 0,
    lastTs: 0,
    time: 0,
    openProgress: 0,
    closingFlag: 0,
    energy: 0,
    presence: 0,
    liveRms: null,
    liveBands: null,

    init(canvas) {
      this.canvas = canvas
      if (canvas) canvas.style.display = 'none'

      if (invoke) {
        invoke('glass_info')
          .then((info) => {
            const hasNative = !!(info && (info.dimensional_wave || info.liquid_glass))
            this.nativeLiquidGlass = hasNative
            if (!hasNative && this.canvas) {
              this.canvas.style.display = 'block'
              this._initFallbackGL()
              this._syncFallbackLoop()
            }
          })
          .catch(() => {})
      } else if (canvas) {
        // Standalone preview without Tauri backend
        this.nativeLiquidGlass = false
        canvas.style.display = 'block'
        this._initFallbackGL()
      }
    },

    _initFallbackGL() {
      if (!this.canvas || this.gl) return
      this._resize()
      window.addEventListener('resize', () => this._resize())
      try {
        const gl = this.canvas.getContext('webgl2', {
          alpha: true,
          premultipliedAlpha: true,
          antialias: true,
          depth: false,
          stencil: false,
          powerPreference: 'low-power',
        })
        if (gl) {
          this.gl = gl
          this.prog = createProgram(gl)
          this.vao = gl.createVertexArray()
          for (const n of ['uRes', 'uTime', 'uOpen', 'uClosing', 'uEnergy', 'uPresence', 'uLow', 'uMid', 'uHigh']) {
            this.u[n] = gl.getUniformLocation(this.prog, n)
          }
          gl.clearColor(0, 0, 0, 0)
          gl.clear(gl.COLOR_BUFFER_BIT)
        }
      } catch (err) {
        console.warn('[vox wave] fallback WebGL2 unavailable:', err)
      }
    },

    _resize() {
      if (!this.canvas) return
      const dpr = Math.min(window.devicePixelRatio || 1, 2)
      const w = Math.max(1, Math.round((this.canvas.clientWidth || 520) * dpr))
      const h = Math.max(1, Math.round((this.canvas.clientHeight || 148) * dpr))
      if (this.canvas.width !== w || this.canvas.height !== h) {
        this.canvas.width = w
        this.canvas.height = h
      }
    },

    setState(s) {
      this.state = s || 'idle'
      if (invoke) {
        invoke('set_wave_state', {
          state: this.state,
          panelsOpen: this.panelsOpen,
        }).catch(() => {})
      }
      if (!this.nativeLiquidGlass) this._syncFallbackLoop()
    },

    setStyle(style) {
      if (invoke && style) {
        return invoke('set_wave_style', { style: String(style) }).catch(() => null)
      }
      return Promise.resolve(null)
    },

    setPanelsOpen(open) {
      const next = !!open
      if (this.panelsOpen === next) return
      this.panelsOpen = next
      if (invoke) {
        invoke('set_wave_state', {
          state: this.state,
          panelsOpen: this.panelsOpen,
        }).catch(() => {})
      }
      if (!this.nativeLiquidGlass) this._syncFallbackLoop()
    },

    setAudioSample(rms, bands) {
      this.liveRms = (rms === null || rms === undefined) ? null : rms
      this.liveBands = bands || null

      if (invoke && ACTIVE_STATES.has(this.state) && !this.panelsOpen) {
        const now = performance.now()
        if (this.liveRms !== null) {
          // Throttle live multi-band IPC to ~42 Hz while speaking/listening
          if (now - this.lastAudioSentAt >= 24) {
            this.lastAudioSentAt = now
            this.hadLiveAudio = true
            const b = this.liveBands || { low: 0, mid: 0, high: 0 }
            invoke('set_wave_audio', {
              rms: this.liveRms,
              low: b.low || 0,
              mid: b.mid || 0,
              high: b.high || 0,
            }).catch(() => {})
          }
        } else if (this.hadLiveAudio) {
          this.hadLiveAudio = false
          invoke('set_wave_audio', { rms: null, low: 0, mid: 0, high: 0 }).catch(() => {})
        }
      }
    },

    _syncFallbackLoop() {
      const want = ACTIVE_STATES.has(this.state) && !this.panelsOpen
      if ((want || this.openProgress > 0.002) && !this.raf && this.gl) {
        this.lastTs = performance.now()
        this.raf = requestAnimationFrame((ts) => this._tickFallback(ts))
      }
    },

    _tickFallback(ts) {
      this.raf = 0
      if (this.nativeLiquidGlass || !this.gl) return
      const dt = Math.min(0.05, Math.max(0.001, (ts - this.lastTs) / 1000))
      this.lastTs = ts
      const want = ACTIVE_STATES.has(this.state) && !this.panelsOpen

      if (want) {
        this.closingFlag = 0
        this.openProgress = Math.min(1, this.openProgress + (dt / 0.64) * (0.42 + 1.45 * (1 - this.openProgress)))
      } else {
        this.closingFlag = 1
        this.openProgress = Math.max(0, this.openProgress - (dt / 0.56) * (0.54 + 1.12 * Math.sin(this.openProgress * Math.PI * 0.85)))
      }

      if (!want && this.openProgress <= 0.002) {
        this.openProgress = 0
        this.gl.viewport(0, 0, this.canvas.width, this.canvas.height)
        this.gl.clearColor(0, 0, 0, 0)
        this.gl.clear(this.gl.COLOR_BUFFER_BIT)
        return
      }

      this.time += dt
      const pTarget = want ? (this.state === 'active' ? 0.5 : 1.0) : this.presence
      this.presence += (pTarget - this.presence) * (1 - Math.exp(-dt * 8))
      const eTarget = this.liveRms !== null
        ? Math.min(1, Math.sqrt(Math.max(0, this.liveRms) / 0.13))
        : 0.30 + 0.25 * (0.5 + 0.5 * Math.sin(this.time * 3.8))
      this.energy += (eTarget - this.energy) * (1 - Math.exp(-dt * 14))
      const b = this.liveBands || { low: this.energy, mid: this.energy * 0.85, high: this.energy * 0.68 }

      this._resize()
      const gl = this.gl
      gl.viewport(0, 0, this.canvas.width, this.canvas.height)
      gl.clearColor(0, 0, 0, 0)
      gl.clear(gl.COLOR_BUFFER_BIT)
      gl.useProgram(this.prog)
      gl.bindVertexArray(this.vao)
      gl.uniform2f(this.u.uRes, this.canvas.width, this.canvas.height)
      gl.uniform1f(this.u.uTime, this.time)
      gl.uniform1f(this.u.uOpen, this.openProgress)
      gl.uniform1f(this.u.uClosing, this.closingFlag)
      gl.uniform1f(this.u.uEnergy, this.energy)
      gl.uniform1f(this.u.uPresence, this.presence)
      gl.uniform1f(this.u.uLow, b.low || 0)
      gl.uniform1f(this.u.uMid, b.mid || 0)
      gl.uniform1f(this.u.uHigh, b.high || 0)
      gl.drawArrays(gl.TRIANGLES, 0, 3)

      this.raf = requestAnimationFrame((next) => this._tickFallback(next))
    },
  }

  window.VoxWave = VoxWave
})()
