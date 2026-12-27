//! 마이크 녹음 (16kHz, 모노, 16비트). 녹음할 때만 마이크를 연다.
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::{mem::{size_of, zeroed}, ptr::null, thread::sleep, time::{Duration, Instant}};
use windows_sys::Win32::{
    Foundation::CloseHandle,
    Media::Audio::*,
    System::Threading::{CreateEventW, WaitForSingleObject},
};

const RATE: u32 = 16_000;
const CHUNK: usize = 1_600; // 0.1초
const BUFFERS: usize = 8;

/// `stop`이 켜질 때까지 녹음한다. `level`에는 최근 0.1초의 소리 크기를 넣는다.
pub fn record(stop: &AtomicBool, level: &AtomicU32, on_start: impl FnOnce()) -> Result<Vec<i16>, String> {
    unsafe {
        let event = CreateEventW(null(), 0, 0, null());
        let fmt = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 1,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * 2,
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let mut dev: HWAVEIN = zeroed();
        if waveInOpen(&mut dev, WAVE_MAPPER, &fmt, event as usize, 0, CALLBACK_EVENT) != 0 {
            CloseHandle(event);
            return Err("마이크를 열 수 없어요. 연결과 Windows 마이크 권한을 확인해 주세요".into());
        }
        let hsize = size_of::<WAVEHDR>() as u32;
        let mut data = vec![[0i16; CHUNK]; BUFFERS];
        let mut hdrs: Vec<WAVEHDR> = data
            .iter_mut()
            .map(|b| WAVEHDR { lpData: b.as_mut_ptr() as _, dwBufferLength: (CHUNK * 2) as u32, ..zeroed() })
            .collect();
        for h in hdrs.iter_mut() {
            waveInPrepareHeader(dev, h, hsize);
            waveInAddBuffer(dev, h, hsize);
        }
        let mut pcm: Vec<i16> = Vec::with_capacity(RATE as usize * 20);
        let mut next = 0;
        // 채워진 버퍼를 순서대로 거둔다
        let mut harvest = |hdrs: &mut [WAVEHDR], pcm: &mut Vec<i16>, again: bool| {
            let mut got = false;
            for _ in 0..BUFFERS {
                let h = &mut hdrs[next];
                if std::ptr::addr_of!(h.dwFlags).read_unaligned() & WHDR_DONE == 0 {
                    break;
                }
                let part = std::slice::from_raw_parts(h.lpData as *const i16, h.dwBytesRecorded as usize / 2);
                level.store(peak(part), Relaxed);
                pcm.extend_from_slice(part);
                got |= !part.is_empty();
                if again {
                    waveInAddBuffer(dev, h, hsize);
                }
                next = (next + 1) % BUFFERS;
            }
            got
        };
        if waveInStart(dev) == 0 {
            let mut on_start = Some(on_start);
            let mut last_data = Instant::now();
            while !stop.load(Relaxed) {
                WaitForSingleObject(event, 200);
                if harvest(&mut hdrs, &mut pcm, true) {
                    last_data = Instant::now();
                    // 블루투스 마이크는 늦게 켜지므로, 소리가 실제로 들어온 뒤에 알린다
                    if let Some(f) = on_start.take() {
                        f();
                    }
                } else if last_data.elapsed() > Duration::from_secs(5) {
                    break; // 마이크가 빠졌거나 응답이 없음
                }
            }
            sleep(Duration::from_millis(150)); // 마지막 음절이 잘리지 않게
        }
        waveInReset(dev);
        harvest(&mut hdrs, &mut pcm, false);
        for h in hdrs.iter_mut() {
            waveInUnprepareHeader(dev, h, hsize);
        }
        waveInClose(dev);
        CloseHandle(event);
        if pcm.is_empty() {
            return Err("마이크에서 소리가 들어오지 않아요".into());
        }
        Ok(pcm)
    }
}

pub fn peak(s: &[i16]) -> u32 {
    s.iter().map(|v| v.unsigned_abs() as u32).max().unwrap_or(0)
}

pub fn wav(pcm: &[i16]) -> Vec<u8> {
    let n = (pcm.len() * 2) as u32;
    let mut v = Vec::with_capacity(44 + n as usize);
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + n).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    v.extend_from_slice(&RATE.to_le_bytes());
    v.extend_from_slice(&(RATE * 2).to_le_bytes());
    v.extend_from_slice(b"\x02\0\x10\0data");
    v.extend_from_slice(&n.to_le_bytes());
    pcm.iter().for_each(|s| v.extend_from_slice(&s.to_le_bytes()));
    v
}

#[cfg(test)]
mod tests {
    #[test]
    fn wav_header() {
        let w = super::wav(&[1, -1]);
        assert_eq!((w.len(), &w[0..4], &w[36..40]), (48, &b"RIFF"[..], &b"data"[..]));
        assert_eq!(&w[44..], &[1, 0, 255, 255]);
        assert_eq!(super::peak(&[3, i16::MIN]), 32768);
    }
}
