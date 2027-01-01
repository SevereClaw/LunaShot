//! Звуки программы. Как и вся графика, рождаются из кода: записей и чужих материалов нет.
//! `lunashot --sounds папка` — записать их все в WAV.
use std::{f32::consts::TAU, fs, mem, path::Path, ptr, thread, time::Duration};
use windows_sys::Win32::Media::Audio::*;

const RATE: u32 = 44100;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sound {
    /// Шторка: волна слева направо и пузырьки.
    Open,
    Cancel,
    /// Затвор. Если экран разобьётся — через сколько секунд и насколько звонким стеклом.
    Take { glass: Option<(f32, f32)> },
    /// Колокольчики через столько секунд: чтобы не слиться со стеклом.
    Saved(f32),
    Failed,
    /// Секунда отсчёта; последняя — выше.
    Tick { last: bool },
    Mark,
    Undo,
}

/// Играет, никого не задерживая. Звуки накладываются друг на друга.
pub fn play(sound: Sound, volume: f32) {
    if volume <= 0.0 {
        return;
    }
    thread::spawn(move || {
        // Слух воспринимает громкость неравномерно: так середина ползунка звучит серединой.
        let gain = volume.min(1.0).powf(1.6);
        let pcm: Vec<i16> = render(sound).into_iter().map(|v| (v * gain * 32767.0) as i16).collect();
        unsafe { output(pcm) };
    });
}

/// Нет колонок или звук занят — молчим: из-за этого снимок срываться не должен.
unsafe fn output(mut pcm: Vec<i16>) {
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 2,
        nSamplesPerSec: RATE,
        nAvgBytesPerSec: RATE * 4,
        nBlockAlign: 4,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    let mut device = ptr::null_mut();
    if waveOutOpen(&mut device, WAVE_MAPPER, &format, 0, 0, CALLBACK_NULL) != 0 {
        return;
    }
    let size = mem::size_of::<WAVEHDR>() as u32;
    let mut head = WAVEHDR { lpData: pcm.as_mut_ptr() as _, dwBufferLength: (pcm.len() * 2) as u32, ..mem::zeroed() };
    if waveOutPrepareHeader(device, &mut head, size) == 0 {
        if waveOutWrite(device, &mut head, size) == 0 {
            thread::sleep(Duration::from_secs_f32(pcm.len() as f32 / 2.0 / RATE as f32));
            // Устройство могло начать позже; если оно пропало, вечно не ждём.
            for _ in 0..100 {
                let flags = *std::hint::black_box(&mut head);
                if flags.dwFlags & WHDR_DONE != 0 {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            waveOutReset(device);
        }
        waveOutUnprepareHeader(device, &mut head, size);
    }
    waveOutClose(device);
}

struct Noise(u32);
impl Noise {
    /// От 0 до 1.
    fn unit(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 8) as f32 / (1u32 << 24) as f32
    }
    fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.unit()
    }
}

/// Полосовой фильтр с плавающей частотой: из шума делает волну.
#[derive(Default)]
struct Band {
    low: f32,
    mid: f32,
}
impl Band {
    fn pass(&mut self, x: f32, hz: f32, width: f32) -> f32 {
        let f = (std::f32::consts::PI * hz / RATE as f32).tan();
        let g = 1.0 / (1.0 + f * (f + width));
        let v = x - self.low;
        let mid = g * (self.mid + f * v);
        let low = self.low + f * mid;
        self.mid = 2.0 * mid - self.mid;
        self.low = 2.0 * low - self.low;
        mid * width
    }
}

/// Левый и правый каналы.
struct Track(Vec<[f32; 2]>);

impl Track {
    fn new(seconds: f32) -> Self {
        Track(vec![[0.0; 2]; (seconds * RATE as f32) as usize])
    }

    /// Добавляет голос с секунды `at`. Он получает своё время и отдаёт громкость и место: −1 слева, 1 справа.
    fn add(&mut self, at: f32, len: f32, mut voice: impl FnMut(f32) -> (f32, f32)) {
        let from = (at * RATE as f32) as usize;
        for (i, s) in self.0.iter_mut().skip(from).take((len * RATE as f32) as usize).enumerate() {
            let (v, pan) = voice(i as f32 / RATE as f32);
            let a = (pan.clamp(-1.0, 1.0) + 1.0) * TAU / 8.0;
            s[0] += v * a.cos();
            s[1] += v * a.sin();
        }
    }

    /// Затухающий тон, который скользит от `from` к `to` герц.
    fn tone(&mut self, at: f32, [from, to]: [f32; 2], slide: f32, decay: f32, gain: f32, pan: f32) {
        let mut phase = 0.0;
        self.add(at, decay * 7.0, |t| {
            let hz = to + (from - to) * (-t / slide).exp();
            phase = (phase + hz / RATE as f32).fract();
            ((phase * TAU).sin() * (-t / decay).exp() * (t / 0.003).min(1.0) * gain, pan)
        });
    }

    fn bell(&mut self, at: f32, hz: f32, gain: f32, pan: f32) {
        for (k, decay, g) in [(1.0, 0.34, 1.0), (2.0, 0.2, 0.28), (2.76, 0.13, 0.22), (5.4, 0.05, 0.12)] {
            self.tone(at, [hz * k; 2], 1.0, decay, gain * g, pan);
        }
    }

    /// Волна воды: шум, который проносится с `side` на другую сторону.
    fn wave(&mut self, len: f32, hz: [f32; 3], side: f32, gain: f32, noise: &mut Noise) {
        let (mut a, mut b) = (Band::default(), Band::default());
        self.add(0.0, len, |t| {
            let k = t / len;
            let hz = if k < 0.5 { hz[0] + (hz[1] - hz[0]) * k * 2.0 } else { hz[1] + (hz[2] - hz[1]) * (k * 2.0 - 1.0) };
            let n = noise.range(-1.0, 1.0);
            let v = a.pass(n, hz, 0.7) + 0.5 * b.pass(n, hz * 2.3, 0.5);
            (v * (k * TAU / 2.0).sin().powi(2) * gain, side * (1.0 - 2.0 * k))
        });
    }

    /// Отзвук большого зала под водой: несколько глухих отражений.
    fn echo(&mut self, amount: f32) {
        for (c, delays) in [[1123, 1511, 1867, 2311], [1201, 1423, 1949, 2207]].into_iter().enumerate() {
            let dry: Vec<f32> = self.0.iter().map(|s| s[c]).collect();
            for d in delays {
                let (mut line, mut dull) = (vec![0.0f32; d], 0.0);
                for (i, x) in dry.iter().enumerate() {
                    let back = line[i % d];
                    dull += (back - dull) * 0.45;
                    line[i % d] = x + dull * 0.74;
                    self.0[i][c] += back * amount;
                }
            }
        }
    }

    /// Самое громкое место становится `peak`, конец сходит на нет без щелчка.
    fn finish(mut self, peak: f32) -> Vec<f32> {
        let most = self.0.iter().flatten().fold(1e-6f32, |m, v| m.max(v.abs()));
        let n = self.0.len();
        let fade = (RATE as usize / 25).min(n);
        for (i, s) in self.0.iter_mut().enumerate() {
            let k = peak / most * ((n - i) as f32 / fade as f32).min(1.0);
            *s = s.map(|v| v * k);
        }
        self.0.into_flattened()
    }
}

/// Звук в виде чередующихся отсчётов левого и правого каналов, от −1 до 1.
fn render(sound: Sound) -> Vec<f32> {
    let mut noise = Noise(0x1F2E_3D4C);
    match sound {
        Sound::Open => {
            let mut t = Track::new(0.95);
            t.wave(0.6, [260.0, 1900.0, 700.0], -0.8, 1.0, &mut noise);
            t.tone(0.02, [58.0, 92.0], 0.12, 0.13, 0.35, 0.0);
            for i in 0..7 {
                let hz = noise.range(480.0, 1150.0);
                let at = 0.2 + i as f32 * 0.05 + noise.range(0.0, 0.03);
                t.tone(at, [hz, hz * 1.9], 0.05, 0.022, 0.16, noise.range(-0.7, 0.9));
            }
            t.echo(0.05);
            t.finish(0.5)
        }
        Sound::Cancel => {
            let mut t = Track::new(0.4);
            t.wave(0.32, [1500.0, 800.0, 220.0], 0.7, 1.0, &mut noise);
            t.finish(0.34)
        }
        Sound::Take { glass } => {
            let mut t = Track::new(glass.map_or(0.35, |(at, _)| at + 1.5));
            // Затвор: шторка открылась и закрылась.
            for (at, hz, gain) in [(0.0, 3200.0, 1.0), (0.055, 2300.0, 0.8)] {
                let mut band = Band::default();
                t.add(at, 0.05, |t| (band.pass(noise.range(-1.0, 1.0), hz, 0.9) * (-t / 0.007).exp() * gain, 0.0));
            }
            t.tone(0.0, [170.0, 62.0], 0.03, 0.05, 0.5, 0.0);
            if let Some((at, pitch)) = glass {
                // Удар, затем осколки: сначала густо, потом всё реже.
                let mut band = Band::default();
                t.add(at, 0.3, |t| (band.pass(noise.range(-1.0, 1.0), 5200.0, 1.3) * (-t / 0.045).exp() * 1.1, 0.0));
                t.tone(at, [120.0, 44.0], 0.05, 0.11, 0.8, 0.0);
                for _ in 0..64 {
                    let late = noise.unit().powi(2);
                    let hz = (1700.0 * 4.6f32.powf(noise.unit()) * pitch).min(14000.0);
                    let (decay, pan) = (noise.range(0.018, 0.13), noise.range(-1.0, 1.0));
                    let gain = 0.2 * (1.0 - 0.75 * late);
                    t.tone(at + late * 0.6, [hz; 2], 1.0, decay, gain, pan);
                    t.tone(at + late * 0.6, [hz * 1.53; 2], 1.0, decay * 0.5, gain * 0.5, pan);
                }
                t.echo(0.06);
            }
            t.finish(0.62)
        }
        Sound::Saved(wait) => {
            let wait = wait.clamp(0.0, 3.0);
            let mut t = Track::new(wait + 1.9);
            // Ми, си, фа-диез: светло и без точки в конце.
            for (i, hz) in [659.26, 987.77, 1479.98].into_iter().enumerate() {
                t.bell(wait + i as f32 * 0.085, hz, 0.5, i as f32 * 0.4 - 0.4);
            }
            t.echo(0.09);
            t.finish(0.4)
        }
        Sound::Failed => {
            let mut t = Track::new(1.0);
            for (at, hz) in [(0.0, 311.13), (0.15, 233.08)] {
                t.tone(at, [hz; 2], 1.0, 0.13, 0.6, 0.0);
                t.tone(at, [hz * 3.0; 2], 1.0, 0.06, 0.1, 0.0);
            }
            t.echo(0.06);
            t.finish(0.42)
        }
        Sound::Tick { last } => {
            let mut t = Track::new(0.25);
            let hz = if last { 1318.5 } else { 880.0 };
            t.tone(0.0, [hz * 1.5, hz], 0.004, 0.03, 0.6, 0.0);
            t.tone(0.0, [hz * 2.76; 2], 1.0, 0.01, 0.2, 0.0);
            t.finish(0.34)
        }
        Sound::Mark | Sound::Undo => {
            let mut t = Track::new(0.22);
            let way = if sound == Sound::Mark { [380.0, 980.0] } else { [900.0, 330.0] };
            t.tone(0.0, way, 0.04, 0.028, 0.6, 0.0);
            t.finish(0.32)
        }
    }
}

const ALL: [(&str, Sound); 10] = [
    ("открытие", Sound::Open),
    ("отмена", Sound::Cancel),
    ("снимок", Sound::Take { glass: Some((0.13, 1.0)) }),
    ("снимок без анимации", Sound::Take { glass: None }),
    ("сохранено", Sound::Saved(0.0)),
    ("ошибка", Sound::Failed),
    ("отсчёт", Sound::Tick { last: false }),
    ("отсчёт, последняя секунда", Sound::Tick { last: true }),
    ("пометка", Sound::Mark),
    ("пометка убрана", Sound::Undo),
];

/// Записывает все звуки в папку, чтобы их можно было послушать отдельно.
pub fn export(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    for (i, (name, sound)) in ALL.into_iter().enumerate() {
        let pcm: Vec<u8> = render(sound).into_iter().flat_map(|v| ((v * 32767.0) as i16).to_le_bytes()).collect();
        let size = pcm.len() as u32;
        let mut wav = Vec::with_capacity(pcm.len() + 44);
        wav.extend(b"RIFF");
        wav.extend((size + 36).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        for v in [1u16, 2] {
            wav.extend(v.to_le_bytes());
        }
        wav.extend(RATE.to_le_bytes());
        wav.extend((RATE * 4).to_le_bytes());
        for v in [4u16, 16] {
            wav.extend(v.to_le_bytes());
        }
        wav.extend(b"data");
        wav.extend(size.to_le_bytes());
        wav.extend(pcm);
        fs::write(dir.join(format!("{i} {name}.wav")), wav).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sounds_are_clean_and_end_in_silence() {
        for (name, sound) in ALL {
            let s = render(sound);
            assert!(s.iter().all(|v| v.is_finite() && v.abs() <= 0.63), "{name}: перегруз");
            assert!(s.iter().any(|v| v.abs() > 0.2), "{name}: не слышно");
            assert!(s[s.len() - 2..].iter().all(|v| v.abs() < 0.001), "{name}: щелчок в конце");
            let mean = s.iter().sum::<f32>() / s.len() as f32;
            assert!(mean.abs() < 0.01, "{name}: смещение {mean}");
            assert_eq!(s, render(sound), "{name}: каждый раз одинаковый");
        }
    }

    #[test]
    fn glass_breaks_when_the_screen_does_and_bells_wait() {
        let loud = |s: &[f32], from: f32, to: f32| {
            let at = |t: f32| (t * RATE as f32) as usize * 2;
            s[at(from)..at(to)].iter().fold(0.0f32, |m, v| m.max(v.abs()))
        };
        let s = render(Sound::Take { glass: Some((0.5, 1.0)) });
        assert!(loud(&s, 0.3, 0.49) < 0.05 && loud(&s, 0.5, 0.6) > 0.3);
        let s = render(Sound::Saved(0.5));
        assert!(loud(&s, 0.0, 0.49) == 0.0 && loud(&s, 0.5, 0.8) > 0.3);
    }
}
