//! Audio output. The sandboxed worker cannot open audio devices, so it ships
//! PCM over the pipe and the broker plays it via waveOut.

use std::ptr::null_mut;
use windows_sys::Win32::Media::Audio::*;
use windows_sys::Win32::Media::MMSYSERR_NOERROR;

const NBUF: usize = 8;

pub struct Player {
    hwo: HWAVEOUT,
    rate: u32,
    hdrs: Vec<Box<WAVEHDR>>,
    bufs: Vec<Vec<u8>>,
}

impl Player {
    pub fn new() -> Self {
        Player { hwo: null_mut(), rate: 0, hdrs: vec![], bufs: vec![] }
    }

    fn open(&mut self, rate: u32) -> bool {
        self.close();
        let fmt = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * 4,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let mut h = null_mut();
        if unsafe { waveOutOpen(&mut h, WAVE_MAPPER, &fmt, 0, 0, CALLBACK_NULL) } != MMSYSERR_NOERROR {
            return false;
        }
        self.hwo = h;
        self.rate = rate;
        self.bufs = (0..NBUF).map(|_| Vec::new()).collect();
        self.hdrs = (0..NBUF).map(|_| Box::new(unsafe { std::mem::zeroed::<WAVEHDR>() })).collect();
        for hd in &mut self.hdrs {
            hd.dwFlags = WHDR_DONE;
        }
        true
    }

    fn close(&mut self) {
        if !self.hwo.is_null() {
            unsafe {
                waveOutReset(self.hwo);
                for hd in &mut self.hdrs {
                    if hd.dwFlags & WHDR_PREPARED != 0 {
                        waveOutUnprepareHeader(self.hwo, &mut **hd, std::mem::size_of::<WAVEHDR>() as u32);
                    }
                }
                waveOutClose(self.hwo);
            }
            self.hwo = null_mut();
        }
    }

    /// Queues PCM; drops it if the device is already `NBUF` buffers behind (bounds latency).
    pub fn play(&mut self, rate: u32, data: &[u8]) {
        if (self.hwo.is_null() || self.rate != rate) && !self.open(rate) {
            return;
        }
        for i in 0..NBUF {
            if self.hdrs[i].dwFlags & WHDR_DONE != 0 {
                unsafe {
                    if self.hdrs[i].dwFlags & WHDR_PREPARED != 0 {
                        waveOutUnprepareHeader(self.hwo, &mut *self.hdrs[i], std::mem::size_of::<WAVEHDR>() as u32);
                    }
                    self.bufs[i].clear();
                    self.bufs[i].extend_from_slice(data);
                    let hd = &mut *self.hdrs[i];
                    *hd = std::mem::zeroed();
                    hd.lpData = self.bufs[i].as_mut_ptr();
                    hd.dwBufferLength = self.bufs[i].len() as u32;
                    waveOutPrepareHeader(self.hwo, hd, std::mem::size_of::<WAVEHDR>() as u32);
                    waveOutWrite(self.hwo, hd, std::mem::size_of::<WAVEHDR>() as u32);
                }
                return;
            }
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.close();
    }
}
