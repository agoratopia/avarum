//! Zero-dependency synthesized audio cue engine built on the Web Audio API
//! inside the active WebView2 runtime (`--autoplay-policy=no-user-gesture-required`).

/// Built-in synthesized notification audio tone presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TonePreset {
    /// No sound played.
    Silent,
    /// Single warm muted blip suitable for routine info notices.
    #[default]
    Subtle,
    /// Gentle ascending two-note fifth suitable for profitable opportunities.
    Chime,
    /// Soft low double pulse suitable for warnings and order drift.
    DoubleLow,
    /// Crisp three-note triad suitable for critical shocks and urgent errors.
    Alert,
}

/// One synthesized tone note: `(frequency_hz, offset_secs, duration_secs, oscillator_type)`.
struct ToneStep {
    freq_hz: f64,
    offset_s: f64,
    duration_s: f64,
    wave: &'static str,
    gain_scale: f64,
}

const SUBTLE_STEPS: &[ToneStep] = &[ToneStep {
    freq_hz: 523.25, // C5
    offset_s: 0.0,
    duration_s: 0.14,
    wave: "sine",
    gain_scale: 0.85,
}];

const CHIME_STEPS: &[ToneStep] = &[
    ToneStep {
        freq_hz: 587.33, // D5
        offset_s: 0.0,
        duration_s: 0.14,
        wave: "sine",
        gain_scale: 0.9,
    },
    ToneStep {
        freq_hz: 880.0, // A5 (perfect fifth)
        offset_s: 0.085,
        duration_s: 0.22,
        wave: "triangle",
        gain_scale: 0.85,
    },
];

const DOUBLE_LOW_STEPS: &[ToneStep] = &[
    ToneStep {
        freq_hz: 392.0, // G4
        offset_s: 0.0,
        duration_s: 0.11,
        wave: "triangle",
        gain_scale: 0.9,
    },
    ToneStep {
        freq_hz: 349.23, // F4
        offset_s: 0.125,
        duration_s: 0.16,
        wave: "triangle",
        gain_scale: 0.85,
    },
];

const ALERT_STEPS: &[ToneStep] = &[
    ToneStep {
        freq_hz: 659.25, // E5
        offset_s: 0.0,
        duration_s: 0.10,
        wave: "triangle",
        gain_scale: 0.95,
    },
    ToneStep {
        freq_hz: 830.61, // G#5
        offset_s: 0.075,
        duration_s: 0.10,
        wave: "triangle",
        gain_scale: 0.95,
    },
    ToneStep {
        freq_hz: 987.77, // B5
        offset_s: 0.15,
        duration_s: 0.22,
        wave: "sine",
        gain_scale: 1.0,
    },
];

fn steps_for_preset(preset: TonePreset) -> &'static [ToneStep] {
    match preset {
        TonePreset::Silent => &[],
        TonePreset::Subtle => SUBTLE_STEPS,
        TonePreset::Chime => CHIME_STEPS,
        TonePreset::DoubleLow => DOUBLE_LOW_STEPS,
        TonePreset::Alert => ALERT_STEPS,
    }
}

/// Computes perceptual master peak gain (`0.0..=0.28`) from a `0..=100` volume slider.
pub fn compute_master_gain(volume_pct: u8) -> f64 {
    let clamped = f64::from(volume_pct.min(100)) / 100.0;
    clamped * clamped * 0.28
}

/// Builds a self-contained Web Audio API snippet that synthesizes `preset` at
/// `volume_pct` (`0..=100`), returning `None` when muted or [`TonePreset::Silent`].
///
/// Reuses a single `window.__poeAudioCtx`, resumes it if suspended, and applies
/// smooth attack/release envelopes to avoid oscillator clicks or pops.
pub fn build_tone_js(preset: TonePreset, volume_pct: u8) -> Option<String> {
    let steps = steps_for_preset(preset);
    if steps.is_empty() || volume_pct == 0 {
        return None;
    }
    let master_gain = compute_master_gain(volume_pct);
    if master_gain <= 1.0e-5 {
        return None;
    }

    let mut notes = String::from("[");
    for (idx, step) in steps.iter().enumerate() {
        if idx > 0 {
            notes.push(',');
        }
        let peak = (master_gain * step.gain_scale).clamp(0.0005, 0.30);
        let entry = format!(
            "{{f:{:.2},o:{:.3},d:{:.3},w:\"{}\",g:{:.5}}}",
            step.freq_hz, step.offset_s, step.duration_s, step.wave, peak
        );
        notes.push_str(&entry);
    }
    notes.push(']');

    Some(format!(
        r"(function(notes){{try{{var AC=window.AudioContext||window.webkitAudioContext;if(!AC)return;var ctx=window.__poeAudioCtx;if(!ctx||ctx.state==='closed'){{ctx=new AC();window.__poeAudioCtx=ctx;}}var play=function(){{var now=ctx.currentTime+0.01;for(var i=0;i<notes.length;i++){{var n=notes[i];var osc=ctx.createOscillator();var gain=ctx.createGain();osc.type=n.w;osc.frequency.setValueAtTime(n.f,now+n.o);gain.gain.setValueAtTime(0.0001,now+n.o);gain.gain.linearRampToValueAtTime(n.g,now+n.o+0.012);gain.gain.exponentialRampToValueAtTime(0.0001,now+n.o+n.d);osc.connect(gain);gain.connect(ctx.destination);osc.start(now+n.o);osc.stop(now+n.o+n.d+0.02);}}}};if(ctx.state==='suspended'){{ctx.resume().then(play).catch(function(){{}});}}else{{play();}}}}catch(_){{}}}})({notes});"
    ))
}

/// Plays `preset` at `volume_pct` inside the current Dioxus WebView2 document.
pub fn play_tone(preset: TonePreset, volume_pct: u8) {
    if let Some(script) = build_tone_js(preset, volume_pct) {
        let _ = dioxus::document::eval(&script);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silent_or_zero_volume_produces_no_script() {
        assert_eq!(build_tone_js(TonePreset::Silent, 80), None);
        assert_eq!(build_tone_js(TonePreset::Chime, 0), None);
        assert_eq!(build_tone_js(TonePreset::Alert, 0), None);
    }

    #[test]
    fn active_presets_generate_enveloped_web_audio_scripts() {
        for preset in [
            TonePreset::Subtle,
            TonePreset::Chime,
            TonePreset::DoubleLow,
            TonePreset::Alert,
        ] {
            let js = build_tone_js(preset, 60).expect("script expected");
            assert!(js.contains("AudioContext"));
            assert!(js.contains("linearRampToValueAtTime"));
            assert!(js.contains("exponentialRampToValueAtTime"));
            assert!(!js.contains("NaN"));
        }
    }

    #[test]
    fn master_gain_clamps_volume_above_100() {
        let at_100 = compute_master_gain(100);
        let at_255 = compute_master_gain(255);
        assert!((at_100 - 0.28).abs() < 1.0e-9);
        assert!((at_255 - at_100).abs() < 1.0e-9);
        assert!(compute_master_gain(50) < at_100);
    }
}
