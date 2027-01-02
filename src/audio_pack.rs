//! CGRM-Audio as a backpack: sounds from notes or from a formula of time, and what can be measured in them.

use cgrm_audio::{render_audio, render_audio_viz_png, AudioSpec};
use serde_json::{json, Map, Value};

use crate::backpack::{with_numbers, Answer, Backpack, Doubt, Field, Refusal, Tone, Values, View, Warning};
use crate::media::{file_name, keep, Kind};

const WORDS: &[&str] = &[
    "sound", "sonido", "audio", "melody", "melodía", "melodia", "chord", "acorde", "listen", "escuchar", "doppler",
    "beat frequency", "beats per second", "batido", "pulsaciones", "synth", "sintetiza", "musical", "música", "musica",
    "overtone", "armónico", "armonico", "tuning fork", "diapasón", "diapason", " tone ", " tono ", "440 hz", ".wav",
    " sonar", "suene", "campana", "alarma", "sirena", "pitido", "que pita", "beeps", "siren ", "an alarm that", "knocks on", "guitar", "piano", "violin", "violín", "suenan juntos",
];

/// How people ask for the sound of a thing, without the word.
const SOUNDS_LIKE: &[&str] = &[
    "cómo suena", "como suena", "cómo sonar", "como sonar", "a qué suena", "a que suena", "hazme oír", "hazme oir", "quiero oír", "quiero oir",
    "déjame oír", "dejame oir", "qué ruido hace", "que ruido hace", "el ruido de", "sound like", "how does", "how do", "let me hear", "want to hear", "the noise of",
];

/// What sounds like a question about sounds and isn't.
const NOT_HEARD: &[&str] = &[
    // The speed of sound is a number for a calculation, and nobody wants to hear it.
    "speed of sound", "velocidad del sonido",
    "me suena", "te suena", "le suena", "nos suena", "suena bien", "suena mal", "suena raro", "suena lógico", "suena logico",
    "sounds good", "sounds right", "sounds wrong", "sound argument", "argument sound", "sound reasoning", "reasoning sound", "logically sound",
    "sound like a good", "sound like a bad", "sound like a plan",
];

/// A name or a sentence sounds well or badly, and has no sound to make.
const WRITTEN: &[&str] = &["frase", "nombre", "título", "titulo", "palabra", "sentence", " name", " title", " word", "phrase"];

/// Pieces that someone may ask to play, or only ask about.
const PIECES: &[&str] = &["sinfonía", "sinfonia", "symphony", "canción", "cancion", "song", "sonata", "himno", "anthem", "nana", "lullaby"];
const PLAY: &[&str] = &["simul", "toca", "tócame", "play", "haz", "make", "crea", "genera", "reproduc", "compón", "compon una", "compose a", "interpreta"];

fn plays_a_piece(low: &str) -> bool {
    let words = || low.split(|c: char| !c.is_alphanumeric());
    PIECES.iter().any(|p| words().any(|w| w.trim_end_matches('s') == *p)) && PLAY.iter().any(|p| words().any(|w| w.starts_with(p.split(' ').next().unwrap_or(p))) && low.contains(p))
}

/// Whether the question is about the sound of a thing of the world, and not of notes or hertz.
fn sounds_like(prompt: &str) -> bool {
    let low = prompt.to_lowercase();
    let heard = |w: &str| low.contains(w) && (!w.starts_with("how do") || low.contains("sound"));
    SOUNDS_LIKE.iter().any(|w| heard(w)) && !WRITTEN.iter().any(|w| low.contains(w)) && !low.contains("hz")
}

const GUIDE: &str = r#"Makes a sound and measures it. One command, with one of these forms:
- a tone that stays, glides or pulses: "duration_s":4,"tone":{"from_hz":200,"to_hz":500,"pulses_per_s":2,"fade":0}. Lab writes its formula, so never write a changing pitch yourself (with "sin(tau*f*t)" it ends where nobody asked). Without to_hz it stays, pulses_per_s is how many times a second it gets loud and soft, and fade is how fast it dies out (0 it doesn't, 3 in a second, 20 at once). Several at once: "tone":[{...},{...}]
- a formula of t in seconds, for left l and right r, with duration_s: "math_code":"s = 0.4*sin(tau*440*t) + 0.4*sin(tau*444*t); l = s; r = s"
- notes as NOTE:BEATS@VOLUME, one after the other, with the names of the question (A3 or La3): "bpm":96,"engine":"karplus","pattern":"A3:1 C4:1 ~:1 E4:2@0.7". ~ is a rest. ONLY notes that sound at the same time go in brackets, as a chord: [A3,C4,E4]:2. A beat lasts 60/bpm seconds.
- several at once: "tracks":[{"name":"bass","engine":"fm","pattern":"A2:4"},{"name":"wind","math_code":"s = 0.2*noise(300*t,0); l = s; r = s"}]
engine: karplus (plucked string), fm (bell, piano), subtractive (strings, bass), percussion (kick snare hihat clap tom timpani, and no notes).
A whole symphony or song is too long, and you can't copy one that exists: make a short part of 5 to 15 s in its style, and tell me that it is only that.
Keep the sum below 1, or all of it is turned down. A formula has only t: give every other name its value first, and end with l = ...; r = ..."#;

const CHORD: (&str, &str) = (
    "Play on a piano, at 120 bpm, F4 and then E4, half a second each, and an A minor chord of 1 second at the end.",
    r#"{"op":"audio","title":"Two notes and a chord","bpm":120,"engine":"fm","pattern":"F4:1 E4:1 [A3,C4,E4]:2"}"#,
);
const GLIDE: (&str, &str) = (
    "Make a 4 s sound that rises from 200 to 500 Hz.",
    r#"{"op":"audio","title":"Rising tone","duration_s":4,"tone":{"from_hz":200,"to_hz":500}}"#,
);
const SWELL: (&str, &str) = (
    "Make a 3 s sound of a 200 Hz tone that grows from nothing.",
    r#"{"op":"audio","title":"Growing tone","duration_s":3,"math_code":"s = 0.6*(t/3)*sin(tau*200*t); l = s; r = s"}"#,
);
const PASSES: (&str, &str) = (
    "A horn of 400 Hz passes at 20 m/s, 5 m from me. Let me hear 8 s of it.",
    r#"{"op":"audio","title":"Passing horn","duration_s":8,"math_code":"c = 343; v = 20; d = 5; ts = t - 4; te = (c*c*ts - sqrt(c*c*v*v*ts*ts + (c*c - v*v)*d*d))/(c*c - v*v); s = 0.6*d/sqrt(d*d + v*v*ts*ts)*sin(tau*400*te); l = s; r = s"}"#,
);

/// It has all that a small thing in a room needs: a pitch that moves, a fade, a repetition and the echo.
const CALLS: (&str, &str) = (
    "How does a small bird that calls twice sound in a cave?",
    r#"{"op":"audio","title":"Bird in a cave","duration_s":3,"reverb":0.5,"math_code":"u = mod(t, 0.9); on = 1 - step(1.8, t); s = 0.5*on*exp(-9*u)*sin(tau*(2200*u + 1500*u*u)); l = s; r = s"}"#,
);

const OF_A_THING: &str = r#"
I want to hear it, so make the sound of MY thing, as close as a formula gets. The bird is only an example: take its form, and never its numbers, its title or its words. Before the command, think how MY thing makes its sound, and choose:
- Once, again and again, or all the time? Once: u = t. Again: u = mod(t, seconds between two). All the time, and it has no u.
- A note or a noise? What is hit, rings, turns or calls has a note: sin(tau*(f*u + a*u*u)). Air, water or sand that runs has none: noise(f*t, 0).
- How high is f? The smaller the thing, the higher: an insect or a coin, 2000 to 5000 Hz; what fits in a hand, 500 to 2000; a person or a door, 100 to 500; a machine, a big drum or an engine, 40 to 120.
- Does the pitch move? a > 0 when it rises, as in a hole that closes; a < 0 when it falls, as in what slows down or goes away; 0 when it stays. At the time u the pitch is f + 2*a*u.
- How does it end? Multiply by exp(-k*u): metal and glass ring, k from 1 to 6; wood and plastic, 15 to 30; what is soft or wet, 20 to 60. What sounds all the time gets louder and softer: (0.7 + 0.3*sin(tau*0.3*t)).
- Where is it? "reverb" goes from 0 (outside or a treated room) to 0.65 (a cave or a church).
Most things are two of these added, each one at 0.1 to 0.5."#;

const DOPPLER: &str = "\nFor something that passes by, take the formula of the example whole and change f0, v, d and the middle of ts. Never multiply a changing frequency by t.";

const USAGE: &str = r#"{"op":"audio","duration_s":2,"math_code":"s = 0.5*sin(tau*440*t); l = s; r = s"} or {"op":"audio","bpm":96,"engine":"karplus","pattern":"A3:1 E4:1"}"#;

fn passes_by(prompt: &str) -> bool {
    let low = prompt.to_lowercase();
    ["doppler", "siren", "ambulanc"].iter().any(|w| low.contains(w))
}

pub struct AudioPack;

impl Backpack for AudioPack {
    fn id(&self) -> &'static str {
        "audio"
    }

    fn name(&self) -> &'static str {
        "CGRM-Audio"
    }

    fn ops(&self) -> &'static [&'static str] {
        &["audio"]
    }

    fn matches(&self, prompt: &str) -> bool {
        let low = NOT_HEARD.iter().fold(prompt.to_lowercase(), |low, w| low.replace(w, " "));
        let written = ["sound like", "sounds like"].iter().any(|w| low.contains(w)) && WRITTEN.iter().any(|w| low.contains(w));
        sounds_like(&low) || plays_a_piece(&low) || (!written && WORDS.iter().any(|w| low.contains(w)))
    }

    fn guide(&self, prompt: &str) -> String {
        format!("{GUIDE}{}", if passes_by(prompt) { DOPPLER } else if sounds_like(prompt) { OF_A_THING } else { "" })
    }

    fn examples(&self, prompt: &str) -> Vec<(&'static str, &'static str)> {
        if passes_by(prompt) { vec![PASSES] } else if sounds_like(prompt) { vec![CALLS] } else { vec![CHORD, GLIDE, SWELL] }
    }

    fn doubt(&self, _: &Value, result: &Value, question: &str) -> Option<Doubt> {
        let Some((from, to)) = asked_glide(question) else { return missing_tone(result, question) };
        let (starts, ends) = (result["starts_at"]["value"].as_f64()?, result["ends_at"]["value"].as_f64()?);
        let far = |a: f64, b: f64| (a - b).abs() > 0.15 * b;
        (far(starts, from) || far(ends, to)).then(|| Doubt {
            key: "doubt_glide",
            text: format!(
                "The question asks for a sound from {from} to {to} Hz, and this one goes from about {starts} to {ends} Hz. Use \"tone\":{{\"from_hz\":{from},\"to_hz\":{to}}} with its \"duration_s\", in place of \"math_code\"."
            ),
        })
    }

    fn run(&self, command: &Value) -> Result<Answer, Refusal> {
        let refuse = |error: String| Refusal { error, usage: Some(USAGE) };
        let spec = request(command).map_err(refuse)?;
        let sound = render_audio(&spec).map_err(refuse)?;
        let d = &sound.diagnostics;
        let sheet = render_audio_viz_png(&sound.left, &sound.right, sound.sample_rate, d).map_err(refuse)?;

        // Notes have no level of their own to keep, and most chords need this. A formula does.
        let formulas = spec.tracks.iter().any(|t| t.math_code.is_some());
        let told = d.warnings.iter().filter(|text| formulas || !text.starts_with("The mix was too loud"));
        let mut warnings: Vec<Warning> = told.map(|text| Warning { key: key_of(text), text: text.clone() }).collect();
        if d.silence_pct > 95.0 && warnings.iter().all(|w| w.key != "sound_silent") {
            warnings.push(Warning { key: "sound_silent", text: "Almost nothing sounds.".into() });
        }

        let mut result = json!({
            "ok": true,
            "kind": "audio",
            "verdict": "sound",
            "duration": {"value": d.duration_s, "unit": "s"},
            "peak_dbfs": d.peak_db,
            "warnings": warnings.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(),
        });
        if let Some(echo) = command["reverb"].as_f64().filter(|r| *r > 0.0) {
            result["echo_of_the_room"] = json!({"value": echo, "from": 0, "to": 0.65});
        }
        let mut items = vec![("duration".to_string(), format!("{} s", d.duration_s))];
        // The file goes on with the echo of the last note, and a melody of 2 s seemed to last 3.5.
        if let Some(end) = d.score_end_s {
            result["last_note_ends"] = json!({"value": end, "unit": "s"});
            items.push(("last_note_ends".into(), format!("{end} s")));
        }
        if d.dominant_freq_hz > 1.0 {
            result["strongest_frequency"] = json!({"value": d.dominant_freq_hz, "unit": "Hz"});
            items.push(("strongest_frequency".into(), format!("{} Hz", d.dominant_freq_hz)));
            if let Some(source) = &d.dominant_source {
                result["strongest_frequency"]["is"] = json!(source);
                items.push(("it_is".into(), source.clone()));
            }
            let others: Vec<f64> = d.top_peaks_hz.iter().copied().filter(|f| (f - d.dominant_freq_hz).abs() > 0.5).take(4).collect();
            if !others.is_empty() {
                items.push(("other_frequencies".into(), others.iter().map(|f| format!("{f} Hz")).collect::<Vec<_>>().join(", ")));
                result["other_frequencies"] = json!({"value": others, "unit": "Hz"});
                // With two tones this close, what is heard is how often they meet.
                let apart = (others[0] - d.dominant_freq_hz).abs();
                if (1.0..=30.0).contains(&apart) {
                    result["beats_per_second"] = json!((apart * 100.0).round() / 100.0);
                }
            }
            if let Some(wave) = d.sci_handoff.get("wavelength_air_20c") {
                result["wavelength_in_air"] = json!({"value": wave.value, "unit": wave.unit});
                items.push(("wavelength_in_air".into(), format!("{} {}", wave.value, wave.unit)));
            }
        }
        if let Some((starts, ends)) = glide(&sound.left, sound.sample_rate as f64).filter(|_| formulas) {
            for (name, f) in [("starts_at", starts), ("ends_at", ends)] {
                result[name] = json!({"value": f, "unit": "Hz"});
                items.push((name.into(), format!("{f} Hz")));
            }
        }
        items.push(("peak".into(), format!("{} dBFS", d.peak_db)));

        let says = "The sound was made, and these numbers were measured in it.";
        let media = vec![
            keep(Kind::Sound, "sound", file_name(&spec.title, "wav"), sound.wav_bytes),
            keep(Kind::Picture, "wave", file_name(&spec.title, "png"), sheet),
        ];
        let view = View {
            pack: "audio",
            verdict: "sound",
            says,
            detail: None,
            // Turned down, or shorter, it is still the sound that was asked for.
            tone: if warnings.iter().all(|w| w.key == "sound_as_asked") { Tone::Holds } else { Tone::Unknown },
            fields: fields_of(command),
            values: vec![Values { label: "measured", items }],
            steps: Vec::new(),
            table: None,
            warnings,
            media,
            sha256: sound.diagnostics.sha256.clone(),
        };
        Ok(Answer { result, view })
    }
}

/// Which of the engine's warnings the window has words for. `sound_as_asked` only informs, in the engine's words.
fn key_of(text: &str) -> &'static str {
    const KNOWN: &[(&str, &str)] = &[
        ("samples were cut", "sound_cut"), ("is silent", "sound_silent"), ("not centred on 0", "sound_offset"),
        ("all of it was turned down", "sound_as_asked"), ("duration_s was not given", "sound_as_asked"), ("the rest was left out", "sound_as_asked"),
        ("does not use", "sound_as_asked"),
    ];
    KNOWN.iter().find(|(words, _)| text.contains(words)).map_or("", |(_, key)| key)
}

/// The keys of a track that a command with a single one can have at its top.
const OF_TRACK: &[&str] = &["name", "synth", "engine", "pattern", "math_code", "start_beat", "repeat", "gain", "pan"];

/// The fields that hold words, a formula or notes, where digits are not a number.
const TEXTS: &[&str] = &["op", "title", "name", "engine", "synth", "pattern", "math_code"];

fn request(command: &Value) -> Result<AudioSpec, String> {
    let command = with_numbers(command, TEXTS);
    let mut spec = command.as_object().ok_or("The command is not an object.")?.clone();
    spec.remove("op");
    if let Some(tone) = spec.remove("tone") {
        let seconds = spec.get("duration_s").and_then(Value::as_f64).filter(|s| *s > 0.0).ok_or("A tone needs its \"duration_s\".")?;
        spec.insert("math_code".into(), json!(formula_of(&tone, seconds)?));
    }
    if !spec.contains_key("tracks") {
        let mut only = Map::new();
        for key in OF_TRACK {
            if let Some(v) = spec.remove(*key) {
                only.insert(key.to_string(), v);
            }
        }
        if !only.contains_key("pattern") && !only.contains_key("math_code") && !only.contains_key("synth") {
            return Err("A sound needs 'math_code', 'pattern' or 'tracks'.".into());
        }
        spec.insert("tracks".into(), json!([only]));
    }
    for track in spec.get_mut("tracks").and_then(Value::as_array_mut).ok_or("'tracks' has to be a list.")? {
        long_form(track.as_object_mut().ok_or("Each track has to be an object.")?);
    }
    serde_json::from_value(Value::Object(spec)).map_err(|e| e.to_string())
}

/// The formula of one tone or several. A model that writes it multiplies a changing frequency by t, and then the pitch
/// moves twice as fast: what counts is the phase, which is the sum of the frequency over time.
fn formula_of(tone: &Value, seconds: f64) -> Result<String, String> {
    let one;
    let tones = match tone.as_array() {
        Some(list) => list.as_slice(),
        None => {
            one = [tone.clone()];
            &one[..]
        }
    };
    let loud = 0.5 / tones.len().max(1) as f64;
    let mut parts = Vec::new();
    for t in tones {
        let number = |names: &[&str]| names.iter().find_map(|n| t[*n].as_f64());
        let from = number(&["from_hz", "hz", "frequency"]).filter(|f| (1.0..=20_000.0).contains(f)).ok_or("A tone needs its \"from_hz\", from 1 to 20000.")?;
        let to = number(&["to_hz"]).filter(|f| (1.0..=20_000.0).contains(f)).unwrap_or(from);
        let (pulses, fade) = (number(&["pulses_per_s"]).unwrap_or(0.0), number(&["fade"]).unwrap_or(0.0));
        let mut part = format!("{loud}*sin(tau*({from}*t + ({})*t*t))", (to - from) / (2.0 * seconds));
        if pulses > 0.0 {
            part.push_str(&format!("*(0.5 + 0.5*sin(tau*{pulses}*t))"));
        }
        if fade > 0.0 {
            part.push_str(&format!("*exp(-{fade}*t)"));
        }
        parts.push(part);
    }
    if parts.is_empty() {
        return Err("\"tone\" is empty.".into());
    }
    Ok(format!("s = {}; l = s; r = s", parts.join(" + ")))
}

/// The pitch near the start and near the end of a sound that has only one, when it moves: how often the wave goes up
/// through zero. None for a chord, a noise or a tone that stays.
fn glide(wave: &[f64], rate: f64) -> Option<(f64, f64)> {
    let pitch = |part: &[f64]| {
        let ups: Vec<f64> = part.windows(2).enumerate().filter(|(_, w)| w[0] < 0.0 && w[1] >= 0.0).map(|(i, w)| i as f64 - w[0] / (w[1] - w[0])).collect();
        let mut gaps: Vec<f64> = ups.windows(2).map(|u| u[1] - u[0]).collect();
        if gaps.len() < 3 {
            return None;
        }
        gaps.sort_by(f64::total_cmp);
        let at = |q: f64| gaps[((gaps.len() - 1) as f64 * q) as usize];
        Some((rate / at(0.5), at(0.9) / at(0.1)))
    };
    let n = wave.len() / 12;
    let ((starts, uneven), (ends, _)) = (pitch(wave.get(..n)?)?, pitch(&wave[wave.len() - n..])?);
    (uneven < 1.3 && (starts - ends).abs() > 0.05 * starts).then_some((starts.round(), ends.round()))
}

/// The frequencies between which the question wants the sound to move: "de 200 a 900 Hz", "from 900 Hz to 400 Hz".
fn missing_tone(result: &Value, question: &str) -> Option<Doubt> {
    // The note of the question is not always the one that it wants to hear.
    const OTHER: &[&str] = &[
        "above", "below", "fifth", "octave", "third", "fourth", "higher", "lower", "arriba", "encima", "debajo", "quinta", "octava", "cuarta", "más agud", "más grave que", "filter", "filtr", "noise", "ruido", "pass", "pasa",
        "sample", "muestre", "times a second", "veces por segundo",
    ];
    let low = question.to_lowercase();
    if OTHER.iter().any(|w| low.contains(w)) {
        return None;
    }
    let spaced = low.replace("hz", " hz ");
    let words: Vec<&str> = spaced.split(|c: char| c.is_whitespace() || matches!(c, ',' | '?' | '(' | ')')).map(|w| w.trim_end_matches('.')).filter(|w| !w.is_empty()).collect();
    let mut asked: Vec<f64> = Vec::new();
    for at in (0..words.len()).filter(|i| words[*i] == "hz") {
        // "262, 330 and 392 Hz"
        for w in words[..at].iter().rev() {
            match w.parse::<f64>() {
                Ok(f) => asked.push(f),
                Err(_) if ["and", "y", "e"].contains(w) => {}
                Err(_) => break,
            }
        }
    }
    asked.retain(|f| (30.0..16000.0).contains(f));
    let mut heard = vec![result["strongest_frequency"]["value"].as_f64()?];
    heard.extend(result["other_frequencies"]["value"].as_array().into_iter().flatten().filter_map(Value::as_f64));
    let near = |a: f64, b: f64| (a - b).abs() <= (0.015 * b).max(1.5);
    // A low note on its own can sound by its harmonics.
    let alone = asked.len() == 1;
    let lost = asked.iter().find(|f| !heard.iter().any(|h| near(*h, **f) || (alone && near(*h, (h / **f).round().max(1.0) * **f))))?;
    let list = heard.iter().map(|h| format!("{h:.0}")).collect::<Vec<_>>().join(", ");
    Some(Doubt {
        key: "doubt_tones",
        text: format!("I ask for {lost} Hz and the sound has {list} Hz. Write each frequency of my question as it is: \"tone\":[{{\"from_hz\":{lost}}},...] has one entry for each, all at once. With it go only \"duration_s\" and no \"pattern\", \"bpm\" or \"engine\", because notes such as C4 have other frequencies."),
    })
}

fn asked_glide(question: &str) -> Option<(f64, f64)> {
    let low = question.to_lowercase().replace("hz", " hz ");
    let words: Vec<&str> = low.split(|c: char| c.is_whitespace() || c == ',').filter(|w| !w.is_empty()).collect();
    let number = |w: &&str| w.trim_end_matches('.').parse::<f64>().ok();
    (0..words.len()).find_map(|i| {
        let from = number(words.get(i)?)?;
        let mut rest = words[i + 1..].iter().filter(|w| **w != "hz");
        let joined = ["a", "to", "hasta"].contains(rest.next()?);
        let to = number(rest.next()?)?;
        let hertz = words[i..].iter().take(6).any(|w| *w == "hz");
        (joined && hertz && from != to).then_some((from, to))
    })
}

/// Puts the engine inside `synth` and the formula outside it, which is where models get them wrong.
fn long_form(track: &mut Map<String, Value>) {
    let engine = track.remove("engine");
    let mut synth = match track.remove("synth") {
        Some(Value::Object(o)) => o,
        Some(Value::String(name)) => Map::from_iter([("engine".to_string(), json!(name))]),
        _ => Map::new(),
    };
    if let Some(code) = synth.remove("math_code") {
        track.entry("math_code").or_insert(code);
    }
    if let Some(engine) = engine {
        synth.entry("engine").or_insert(engine);
    }
    // A formula is its own instrument. With another one, the engine looks for notes and finds none.
    if track.contains_key("math_code") && !track.contains_key("pattern") {
        synth.insert("engine".into(), json!("math"));
    }
    if !synth.contains_key("engine") {
        synth.insert("engine".into(), json!(if track.contains_key("math_code") { "math" } else { "subtractive" }));
    }
    track.insert("synth".into(), Value::Object(synth));
    if let Some(Value::String(pattern)) = track.get_mut("pattern") {
        *pattern = letters(&together(pattern));
    }
}

/// `C4,E4,G4:2` is one chord. Without its brackets the engine plays the notes one after the other.
fn together(pattern: &str) -> String {
    let chord = |token: &str| {
        let Some((before, last)) = token.rsplit_once(',') else { return false };
        !token.contains(['[', ']']) && !before.is_empty() && !before.contains(':') && last.contains(':')
    };
    let token = |t: &str| match t.split_once(':') {
        Some((notes, rest)) if chord(t) => format!("[{notes}]:{rest}"),
        _ => t.to_string(),
    };
    pattern.split_whitespace().map(token).collect::<Vec<_>>().join(" ")
}

/// Do re mi, as in Spanish, to letters. La4 is A4.
fn letters(pattern: &str) -> String {
    const NAMES: &[(&str, char)] = &[("sol", 'G'), ("do", 'C'), ("re", 'D'), ("mi", 'E'), ("fa", 'F'), ("la", 'A'), ("si", 'B')];
    let mut out = String::with_capacity(pattern.len());
    let mut rest = pattern;
    let mut inside = false;
    while let Some(c) = rest.chars().next() {
        let named = NAMES.iter().filter(|_| !inside).find(|(name, _)| {
            rest.get(..name.len()).is_some_and(|s| s.eq_ignore_ascii_case(name))
                && rest[name.len()..].trim_start_matches(['#', 'b', '♯', '♭']).starts_with(|c: char| c.is_ascii_digit())
        });
        let taken = match named {
            Some((name, letter)) => {
                out.push(*letter);
                name.len()
            }
            None => {
                out.push(match c {
                    '♯' => '#',
                    '♭' => 'b',
                    c => c,
                });
                c.len_utf8()
            }
        };
        inside = c.is_alphanumeric();
        rest = &rest[taken..];
    }
    out
}

fn fields_of(command: &Value) -> Vec<Field> {
    let mut out = Vec::new();
    let mut add = |path: String, label, of: &str| match command.pointer(&path) {
        Some(Value::String(text)) => out.push(Field { path, label, of: of.into(), value: text.clone(), number: false, tone: None }),
        Some(Value::Number(n)) => out.push(Field { path, label, of: of.into(), value: n.to_string(), number: true, tone: None }),
        _ => {}
    };
    let mut track = |at: &str, of: &str| {
        add(format!("{at}/math_code"), "sound_formula", of);
        add(format!("{at}/synth/math_code"), "sound_formula", of);
        add(format!("{at}/pattern"), "notes", of);
    };
    match command["tracks"].as_array() {
        Some(tracks) => {
            for (i, t) in tracks.iter().enumerate() {
                track(&format!("/tracks/{i}"), t["name"].as_str().unwrap_or(&(i + 1).to_string()));
            }
        }
        None => track("", ""),
    }
    for at in ["/tone".to_string(), "/tone/0".into(), "/tone/1".into(), "/tone/2".into()] {
        for (key, label) in [("from_hz", "from_hz"), ("hz", "from_hz"), ("to_hz", "to_hz"), ("pulses_per_s", "pulses"), ("fade", "fade")] {
            add(format!("{at}/{key}"), label, at.strip_prefix("/tone/").and_then(|n| n.parse::<usize>().ok()).map_or(String::new(), |n| (n + 1).to_string()).as_str());
        }
    }
    add("/bpm".into(), "bpm", "");
    add("/duration_s".into(), "duration", "");
    add("/reverb".into(), "reverb", "");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(command: Value) -> Answer {
        AudioPack.run(&command).unwrap_or_else(|r| panic!("{}", r.error))
    }

    #[test]
    fn a_tone_is_measured_and_not_guessed() {
        let a = run(json!({"op": "audio", "duration_s": 1, "math_code": "s = 0.5*sin(tau*440*t); l = s; r = s"}));
        let f = a.result["strongest_frequency"]["value"].as_f64().unwrap();
        assert!((f - 440.0).abs() < 2.0, "{f}");
        assert_eq!(a.view.tone, Tone::Holds);
        assert_eq!(a.view.media.len(), 2);
        assert_eq!(a.view.fields.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["/math_code", "/duration_s"]);
        assert!(!a.result.to_string().contains("sha256"), "the model gets no hashes");
    }

    #[test]
    fn a_tone_goes_where_it_is_told() {
        let tone = json!({"from_hz": 800, "to_hz": 600, "pulses_per_s": 3});
        assert_eq!(formula_of(&tone, 2.0).unwrap(), "s = 0.5*sin(tau*(800*t + (-50)*t*t))*(0.5 + 0.5*sin(tau*3*t)); l = s; r = s");
        let a = run(json!({"op": "audio", "duration_s": 2, "tone": tone}));
        let at = |name: &str| a.result[name]["value"].as_f64().unwrap();
        assert!((at("starts_at") - 800.0).abs() < 20.0 && (at("ends_at") - 600.0).abs() < 20.0, "{}", a.result);
        assert_eq!(a.view.fields.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["/tone/from_hz", "/tone/to_hz", "/tone/pulses_per_s", "/duration_s"]);
        let two = run(json!({"op": "audio", "duration_s": 2, "tone": [{"hz": 500}, {"hz": 700, "fade": 2}]}));
        assert!((two.result["strongest_frequency"]["value"].as_f64().unwrap() - 500.0).abs() < 1.0);
        assert!(AudioPack.run(&json!({"op": "audio", "tone": {"from_hz": 700}})).is_err_and(|r| r.error.contains("duration_s")));
    }

    #[test]
    fn a_piece_is_played_only_when_asked() {
        for yes in ["Puedes simular la sinfonía de Mozart", "Toca una canción de cuna", "Play a short song"] {
            assert!(AudioPack.matches(yes), "{yes}");
        }
        for no in ["¿Quién escribió la sinfonía 40?", "Who wrote this song?", "¿Cuántas sonatas hay de Mozart?"] {
            assert!(!AudioPack.matches(no), "{no}");
        }
    }

    #[test]
    fn a_glide_that_leaves_its_range_is_doubted() {
        assert_eq!(asked_glide("Un sonido que sube de 200 a 900 Hz en 2 s"), Some((200.0, 900.0)));
        assert_eq!(asked_glide("It falls from 900 Hz to 400 Hz."), Some((900.0, 400.0)));
        assert_eq!(asked_glide("Play 440 Hz for 3 s, and come back to 5"), None);
        let asked = "Make a 3 s sound that falls from 900 Hz to 400 Hz";
        let doubt = |code: &str| {
            let command = json!({"op": "audio", "duration_s": 3, "math_code": code});
            AudioPack.doubt(&command, &run(command.clone()).result, asked).map(|d| d.key)
        };
        assert_eq!(doubt("f = 900 - 500*t/3; s = 0.5*sin(tau*f*t); l = s; r = s"), Some("doubt_glide"));
        assert_eq!(doubt("s = 0.5*sin(tau*(900*t - 83.333*t*t)); l = s; r = s"), None);
    }

    #[test]
    fn the_formula_can_be_inside_the_synth() {
        let a = run(json!({"op": "audio", "duration_s": 1, "tracks": [{"synth": {"engine": "math", "math_code": "l = 0.3*sin(tau*220*t); r = l"}}]}));
        assert_eq!(a.view.fields[0].path, "/tracks/0/synth/math_code");
    }

    #[test]
    fn what_small_models_write_is_understood() {
        assert_eq!(letters("La3:1 [Do4,Mib4]:2 sol#4:1 snare:1 ~:1"), "A3:1 [C4,Eb4]:2 G#4:1 snare:1 ~:1");
        assert_eq!(letters("A3:1 Bb4:1 F#3:2"), "A3:1 Bb4:1 F#3:2");
        assert_eq!(together("C4,E4,G4:2@0.8 A3:1, B3:1 [C4,E4]:1"), "[C4,E4,G4]:2@0.8 A3:1, B3:1 [C4,E4]:1");
        let a = run(json!({"op": "audio", "bpm": "60", "engine": "karplus", "pattern": "La3:1 Si3:1"}));
        assert_eq!(a.view.fields[0].value, "La3:1 Si3:1", "the sheet keeps what was written");
        run(json!({"op": "audio", "duration_s": "1", "engine": "fm", "math_code": "s = 0.5*sin(tau*440*t); l = s; r = s"}));
    }

    #[test]
    fn the_examples_make_the_sound_that_their_question_asks_for() {
        let heard = |(_, command): (&str, &str)| run(serde_json::from_str(command).unwrap());
        for (example, hertz, within) in [(SWELL, 200.0, 0.01), (GLIDE, 350.0, 0.45), (PASSES, 400.0, 0.1), (CALLS, 2300.0, 0.15)] {
            let a = heard(example);
            let f = a.result["strongest_frequency"]["value"].as_f64().unwrap();
            assert!((f / hertz - 1.0).abs() < within && a.view.warnings.is_empty(), "{f} {:?}", a.view.warnings);
        }
        assert!(heard(CHORD).view.warnings.is_empty(), "{:?}", heard(CHORD).view.warnings);
    }

    #[test]
    fn notes_play_and_a_loud_sound_is_told() {
        assert_eq!(run(json!({"op": "audio", "engine": "karplus", "pattern": "A3:1 E4:1"})).view.fields[0].label, "notes");
        let loud = run(json!({"op": "audio", "duration_s": 1, "math_code": "s = 3*sin(tau*440*t); l = s; r = s"}));
        assert!(loud.view.warnings.iter().any(|w| w.key == "sound_cut"), "{:?}", loud.view.warnings);
        assert_eq!(loud.view.tone, Tone::Unknown);
    }

    #[test]
    fn the_notes_are_told_from_their_echo_and_their_harmonics() {
        let a = run(json!({"op": "audio", "bpm": 120, "engine": "karplus", "pattern": "G4:1 A4:1 B4:1 D5:1"}));
        assert_eq!(a.result["last_note_ends"]["value"], 2.0, "{}", a.result);
        assert!(a.result["duration"]["value"].as_f64().unwrap() > 2.0);
        assert!(a.result["strongest_frequency"]["is"].as_str().is_some_and(|s| s.contains("the note of")), "{}", a.result);
        let quieter = run(json!({"op": "audio", "duration_s": 1, "math_code": "s = 1.8*sin(tau*440*t); l = s; r = s"}));
        assert_eq!((quieter.view.warnings.len(), quieter.view.tone), (1, Tone::Holds), "{:?}", quieter.view.warnings);
    }

    #[test]
    fn only_a_question_about_sounds_needs_it() {
        assert!(AudioPack.matches("Let me hear the sound of two forks") && AudioPack.matches("Haz un sonido de 440 Hz"));
        assert!(!AudioPack.matches("What is the speed of sound at 20 degC?"));
        for asked in [
            "como suena una gota de agua al caer en un cuarto acustico?", "¿Cómo sonaría una campana en la Luna?", "hazme oír el viento", "¿Qué ruido hace una puerta vieja?",
            "What does a drop of water sound like in a cave?", "How does a big drum sound?", "Let me hear the rain",
        ] {
            assert!(AudioPack.matches(asked) && AudioPack.examples(asked)[0] == CALLS, "{asked}");
        }
        for other in [
            "Me suena que Cervantes murió en 1616, ¿es así?", "¿Cómo suena esta frase: llego tarde?", "Does this name sound like a brand?", "That sounds good, how do I start?",
            "Is this argument sound?", "How does a car engine work?", "El teléfono suena cada 5 minutos. ¿Cuántas veces en una hora?",
        ] {
            assert!(!AudioPack.matches(other), "{other}");
        }
        assert!(AudioPack.examples("an ambulance and its Doppler effect")[0].1.contains("sqrt") && AudioPack.examples("a chord").len() == 3);
    }

    #[test]
    fn a_mistake_comes_back_with_the_right_form() {
        for wrong in [json!({"op": "audio"}), json!({"op": "audio", "math_code": "l = q", "duration_s": 1}), json!({"op": "audio", "patern": "A3:1"})] {
            let refusal = AudioPack.run(&wrong).unwrap_err();
            assert!(refusal.usage.is_some() && !refusal.error.is_empty());
        }
    }
}
