//! Zero-copy multi-monitor capture via DXGI Desktop Duplication (`IDXGIOutputDuplication`).
//! Keeps persistent GPU snapshot textures (`ID3D11Texture2D`) per monitor so:
//! - PrintScreen capture is a ~0.5-2 ms GPU-only `CopyResource` (0 ms CPU swizzle, 0 MB CPU RAM).
//! - OpenGL renders the D3D11 textures directly via `WGL_NV_DX_interop2` (0 ms upload).
//! - Only the cropped selection sub-rectangle is ever read back to CPU on mouse release.

#![allow(non_snake_case)]

use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use crate::platform;

// ---------------------------------------------------------------- COM / D3D11 / DXGI FFI

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid(u32, u16, u16, [u8; 8]);

const IID_IDXGIDEVICE: Guid = Guid(0x54ec77fa, 0x1377, 0x44e6, [0x8c, 0x32, 0x88, 0xfd, 0x5f, 0x44, 0xc8, 0x4c]);
const IID_IDXGI_OUTPUT1: Guid = Guid(0x00cddea8, 0x939b, 0x4b83, [0xa3, 0x40, 0xa6, 0x85, 0x22, 0x66, 0x66, 0xcc]);
const IID_ID3D11_TEXTURE2D: Guid = Guid(0x6f15aaf2, 0xd208, 0x4e89, [0x9a, 0xb4, 0x48, 0x95, 0x35, 0xd3, 0x4f, 0x9c]);

const D3D_DRIVER_TYPE_HARDWARE: u32 = 1;
const D3D11_SDK_VERSION: u32 = 7;
const D3D11_CREATE_DEVICE_BGRA_SUPPORT: u32 = 0x20;
const DXGI_FORMAT_B8G8R8A8_UNORM: u32 = 87;
const D3D11_USAGE_DEFAULT: u32 = 0;
const D3D11_USAGE_STAGING: u32 = 3;
const D3D11_BIND_SHADER_RESOURCE: u32 = 8;
const D3D11_CPU_ACCESS_READ: u32 = 0x20000;
const D3D11_MAP_READ: u32 = 1;

const DXGI_ERROR_NOT_FOUND: i32 = 0x887A_0002u32 as i32;
const DXGI_ERROR_WAIT_TIMEOUT: i32 = 0x887A_0027u32 as i32;
const DXGI_ERROR_ACCESS_LOST: i32 = 0x887A_0026u32 as i32;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct DxgiOutputDesc {
    device_name: [u16; 32],
    desktop_coordinates: platform::Rect,
    attached_to_desktop: i32,
    rotation: u32,
    monitor: isize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct DxgiOutduplPointerPosition {
    position: [i32; 2],
    visible: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct DxgiOutduplFrameInfo {
    last_present_time: i64,
    last_mouse_update_time: i64,
    accumulated_frames: u32,
    rects_coalesced: i32,
    protected_content_masked_out: i32,
    pointer_position: DxgiOutduplPointerPosition,
    total_metadata_buffer_size: u32,
    pointer_shape_buffer_size: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct DxgiSampleDesc {
    count: u32,
    quality: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct D3d11Texture2dDesc {
    width: u32,
    height: u32,
    mip_levels: u32,
    array_size: u32,
    format: u32,
    sample_desc: DxgiSampleDesc,
    usage: u32,
    bind_flags: u32,
    cpu_access_flags: u32,
    misc_flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct D3d11Box {
    left: u32,
    top: u32,
    front: u32,
    right: u32,
    bottom: u32,
    back: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct D3d11MappedSubresource {
    p_data: *mut u8,
    row_pitch: u32,
    depth_pitch: u32,
}

#[link(name = "d3d11")]
extern "system" {
    fn D3D11CreateDevice(
        adapter: *mut c_void,
        driver_type: u32,
        software: isize,
        flags: u32,
        feature_levels: *const u32,
        feature_level_count: u32,
        sdk_version: u32,
        device: *mut *mut c_void,
        feature_level: *mut u32,
        immediate_context: *mut *mut c_void,
    ) -> i32;
}

#[inline]
unsafe fn vt<F: Copy>(obj: *mut c_void, idx: usize) -> F {
    let table = *(obj as *const *const usize);
    std::mem::transmute_copy(&*table.add(idx))
}

unsafe fn com_release(obj: *mut c_void) {
    if !obj.is_null() {
        let f: extern "system" fn(*mut c_void) -> u32 = vt(obj, 2);
        f(obj);
    }
}

unsafe fn com_qi(obj: *mut c_void, iid: &Guid) -> *mut c_void {
    let f: extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32 = vt(obj, 0);
    let mut out = std::ptr::null_mut();
    if f(obj, iid, &mut out) == 0 {
        out
    } else {
        std::ptr::null_mut()
    }
}

// ---------------------------------------------------------------- Per-Monitor Duplication

struct DupOutput {
    dupl: *mut c_void,
    snapshot: *mut c_void,
    rect: platform::Rect,
    has_frame: bool,
}

unsafe impl Send for DupOutput {}

impl Drop for DupOutput {
    fn drop(&mut self) {
        unsafe {
            com_release(self.snapshot);
            com_release(self.dupl);
        }
    }
}

pub struct DxgiMonitorFrame {
    /// Raw `ID3D11Texture2D*` owned by the global `DxgiCapturer` (valid for `generation`).
    pub dx_tex: usize,
    pub rect: platform::Rect,
}

pub struct DxgiCaptureResult {
    pub d3d_device: usize,
    pub generation: u64,
    pub vx: i32,
    pub vy: i32,
    pub width: u32,
    pub height: u32,
    pub monitors: Vec<DxgiMonitorFrame>,
    pub capture_ms: f32,
}

struct DxgiCapturer {
    device: *mut c_void,
    context: *mut c_void,
    outputs: Vec<DupOutput>,
    generation: u64,
    staging: *mut c_void,
    staging_w: u32,
    staging_h: u32,
}

unsafe impl Send for DxgiCapturer {}

impl Drop for DxgiCapturer {
    fn drop(&mut self) {
        self.outputs.clear();
        unsafe {
            com_release(self.staging);
            com_release(self.context);
            com_release(self.device);
        }
    }
}

impl DxgiCapturer {
    fn new() -> Option<Self> {
        unsafe {
            let mut device = std::ptr::null_mut();
            let mut context = std::ptr::null_mut();
            let mut fl = 0u32;
            let hr = D3D11CreateDevice(
                std::ptr::null_mut(),
                D3D_DRIVER_TYPE_HARDWARE,
                0,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut device,
                &mut fl,
                &mut context,
            );
            if hr != 0 || device.is_null() || context.is_null() {
                return None;
            }
            let mut cap = Self {
                device,
                context,
                outputs: Vec::new(),
                generation: 1,
                staging: std::ptr::null_mut(),
                staging_w: 0,
                staging_h: 0,
            };
            if !cap.rebuild_outputs() {
                return None;
            }
            Some(cap)
        }
    }

    fn rebuild_outputs(&mut self) -> bool {
        self.outputs.clear();
        self.generation = self.generation.wrapping_add(1);
        unsafe {
            let dxgi_dev = com_qi(self.device, &IID_IDXGIDEVICE);
            if dxgi_dev.is_null() {
                return false;
            }
            let get_adapter: extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 = vt(dxgi_dev, 7);
            let mut adapter = std::ptr::null_mut();
            let hr = get_adapter(dxgi_dev, &mut adapter);
            com_release(dxgi_dev);
            if hr != 0 || adapter.is_null() {
                return false;
            }

            let enum_outputs: extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 = vt(adapter, 7);
            let create_tex2d: extern "system" fn(
                *mut c_void,
                *const D3d11Texture2dDesc,
                *const c_void,
                *mut *mut c_void,
            ) -> i32 = vt(self.device, 5);

            let mut idx = 0u32;
            loop {
                let mut out = std::ptr::null_mut();
                let hr = enum_outputs(adapter, idx, &mut out);
                idx += 1;
                if hr == DXGI_ERROR_NOT_FOUND || hr != 0 || out.is_null() {
                    break;
                }

                let get_desc: extern "system" fn(*mut c_void, *mut DxgiOutputDesc) -> i32 = vt(out, 7);
                let mut desc = DxgiOutputDesc::default();
                if get_desc(out, &mut desc) != 0 || desc.attached_to_desktop == 0 {
                    com_release(out);
                    continue;
                }
                let w = (desc.desktop_coordinates.right - desc.desktop_coordinates.left).max(0) as u32;
                let h = (desc.desktop_coordinates.bottom - desc.desktop_coordinates.top).max(0) as u32;
                if w == 0 || h == 0 {
                    com_release(out);
                    continue;
                }

                let out1 = com_qi(out, &IID_IDXGI_OUTPUT1);
                com_release(out);
                if out1.is_null() {
                    continue;
                }

                let dup_fn: extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> i32 = vt(out1, 22);
                let mut dupl = std::ptr::null_mut();
                let hr = dup_fn(out1, self.device, &mut dupl);
                com_release(out1);
                if hr != 0 || dupl.is_null() {
                    continue;
                }

                let tex_desc = D3d11Texture2dDesc {
                    width: w,
                    height: h,
                    mip_levels: 1,
                    array_size: 1,
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    sample_desc: DxgiSampleDesc { count: 1, quality: 0 },
                    usage: D3D11_USAGE_DEFAULT,
                    bind_flags: D3D11_BIND_SHADER_RESOURCE,
                    cpu_access_flags: 0,
                    misc_flags: 0,
                };
                let mut snapshot = std::ptr::null_mut();
                if create_tex2d(self.device, &tex_desc, std::ptr::null(), &mut snapshot) != 0 || snapshot.is_null() {
                    com_release(dupl);
                    continue;
                }

                self.outputs.push(DupOutput {
                    dupl,
                    snapshot,
                    rect: desc.desktop_coordinates,
                    has_frame: false,
                });
            }

            com_release(adapter);
            !self.outputs.is_empty()
        }
    }

    fn capture(&mut self, record_bench: bool) -> Option<DxgiCaptureResult> {
        let t0 = Instant::now();
        if self.outputs.is_empty() && !self.rebuild_outputs() {
            return None;
        }

        let mut need_rebuild = false;
        unsafe {
            let copy_res: extern "system" fn(*mut c_void, *mut c_void, *mut c_void) = vt(self.context, 47);

            for out in &mut self.outputs {
                let acquire: extern "system" fn(
                    *mut c_void,
                    u32,
                    *mut DxgiOutduplFrameInfo,
                    *mut *mut c_void,
                ) -> i32 = vt(out.dupl, 8);
                let release_frame: extern "system" fn(*mut c_void) -> i32 = vt(out.dupl, 14);

                let timeout = if out.has_frame { 0 } else { 50 };
                let mut info = DxgiOutduplFrameInfo::default();
                let mut res = std::ptr::null_mut();
                let hr = acquire(out.dupl, timeout, &mut info, &mut res);

                if hr == 0 && !res.is_null() {
                    let tex = com_qi(res, &IID_ID3D11_TEXTURE2D);
                    com_release(res);
                    if !tex.is_null() {
                        copy_res(self.context, out.snapshot, tex);
                        com_release(tex);
                        out.has_frame = true;
                    }
                    release_frame(out.dupl);
                } else if hr == DXGI_ERROR_WAIT_TIMEOUT {
                    if !out.has_frame {
                        return None;
                    }
                    // No desktop change since last frame -> persistent snapshot is already 100% current!
                } else if hr == DXGI_ERROR_ACCESS_LOST {
                    need_rebuild = true;
                    break;
                } else {
                    return None;
                }
            }

            if need_rebuild {
                if !self.rebuild_outputs() {
                    return None;
                }
                return self.capture(record_bench);
            }

            // Flush GPU command buffer so WGL_NV_DX_interop sees the freshly copied snapshot immediately.
            let flush: extern "system" fn(*mut c_void) = vt(self.context, 111);
            flush(self.context);
        }

        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        let mut monitors = Vec::with_capacity(self.outputs.len());
        for out in &self.outputs {
            min_x = min_x.min(out.rect.left);
            min_y = min_y.min(out.rect.top);
            max_x = max_x.max(out.rect.right);
            max_y = max_y.max(out.rect.bottom);
            monitors.push(DxgiMonitorFrame {
                dx_tex: out.snapshot as usize,
                rect: out.rect,
            });
        }
        let vw = (max_x - min_x).max(1) as u32;
        let vh = (max_y - min_y).max(1) as u32;
        let ms = t0.elapsed().as_secs_f32() * 1000.0;
        if record_bench {
            crate::bench::record_capture(crate::bench::CaptureBackend::Dxgi, ms, 0.0);
        }

        Some(DxgiCaptureResult {
            d3d_device: self.device as usize,
            generation: self.generation,
            vx: min_x,
            vy: min_y,
            width: vw,
            height: vh,
            monitors,
            capture_ms: ms,
        })
    }

    /// Reads back ONLY the cropped selection rectangle from the GPU snapshot textures into a
    /// tightly-packed top-down BGRA8 buffer (ready for zero-swizzle `CF_DIB` clipboard copy!).
    fn readback_crop_bgra(&mut self, abs_x0: i32, abs_y0: i32, abs_x1: i32, abs_y1: i32) -> Option<(u32, u32, Vec<u8>)> {
        if abs_x1 <= abs_x0 || abs_y1 <= abs_y0 {
            return None;
        }
        let cw = (abs_x1 - abs_x0) as u32;
        let ch = (abs_y1 - abs_y0) as u32;
        let mut out_bgra = vec![0u8; (cw as usize) * (ch as usize) * 4];

        unsafe {
            let create_tex2d: extern "system" fn(
                *mut c_void,
                *const D3d11Texture2dDesc,
                *const c_void,
                *mut *mut c_void,
            ) -> i32 = vt(self.device, 5);
            let copy_sub: extern "system" fn(
                *mut c_void,
                *mut c_void,
                u32,
                u32,
                u32,
                u32,
                *mut c_void,
                u32,
                *const D3d11Box,
            ) = vt(self.context, 46);
            let map_fn: extern "system" fn(
                *mut c_void,
                *mut c_void,
                u32,
                u32,
                u32,
                *mut D3d11MappedSubresource,
            ) -> i32 = vt(self.context, 14);
            let unmap_fn: extern "system" fn(*mut c_void, *mut c_void, u32) = vt(self.context, 15);

            for mon in &self.outputs {
                let ix0 = abs_x0.max(mon.rect.left);
                let iy0 = abs_y0.max(mon.rect.top);
                let ix1 = abs_x1.min(mon.rect.right);
                let iy1 = abs_y1.min(mon.rect.bottom);
                if ix1 <= ix0 || iy1 <= iy0 {
                    continue;
                }
                let sw = (ix1 - ix0) as u32;
                let sh = (iy1 - iy0) as u32;

                // Reuse staging texture if large enough, otherwise grow to fit this crop
                if self.staging.is_null() || self.staging_w < sw || self.staging_h < sh {
                    com_release(self.staging);
                    self.staging = std::ptr::null_mut();
                    let desc = D3d11Texture2dDesc {
                        width: sw,
                        height: sh,
                        mip_levels: 1,
                        array_size: 1,
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        sample_desc: DxgiSampleDesc { count: 1, quality: 0 },
                        usage: D3D11_USAGE_STAGING,
                        bind_flags: 0,
                        cpu_access_flags: D3D11_CPU_ACCESS_READ,
                        misc_flags: 0,
                    };
                    if create_tex2d(self.device, &desc, std::ptr::null(), &mut self.staging) != 0
                        || self.staging.is_null()
                    {
                        return None;
                    }
                    self.staging_w = sw;
                    self.staging_h = sh;
                }

                let src_box = D3d11Box {
                    left: (ix0 - mon.rect.left) as u32,
                    top: (iy0 - mon.rect.top) as u32,
                    front: 0,
                    right: (ix1 - mon.rect.left) as u32,
                    bottom: (iy1 - mon.rect.top) as u32,
                    back: 1,
                };
                copy_sub(self.context, self.staging, 0, 0, 0, 0, mon.snapshot, 0, &src_box);

                let mut mapped = D3d11MappedSubresource::default();
                if map_fn(self.context, self.staging, 0, D3D11_MAP_READ, 0, &mut mapped) != 0
                    || mapped.p_data.is_null()
                {
                    return None;
                }

                let dst_x = (ix0 - abs_x0) as usize;
                let dst_y = (iy0 - abs_y0) as usize;
                let dst_stride = (cw as usize) * 4;
                let copy_bytes = (sw as usize) * 4;

                for row in 0..(sh as usize) {
                    let src_ptr = mapped.p_data.add(row * mapped.row_pitch as usize);
                    let src_slice = std::slice::from_raw_parts(src_ptr, copy_bytes);
                    let d_start = (dst_y + row) * dst_stride + dst_x * 4;
                    out_bgra[d_start..d_start + copy_bytes].copy_from_slice(src_slice);
                }

                unmap_fn(self.context, self.staging, 0);
            }
        }

        // Release staging texture if it was large so idle RAM stays minimal
        if self.staging_w * self.staging_h > 1024 * 1024 {
            unsafe {
                com_release(self.staging);
            }
            self.staging = std::ptr::null_mut();
            self.staging_w = 0;
            self.staging_h = 0;
        }

        Some((cw, ch, out_bgra))
    }
}

static CAPTURER: OnceLock<Mutex<Option<DxgiCapturer>>> = OnceLock::new();

fn lock_capturer() -> &'static Mutex<Option<DxgiCapturer>> {
    CAPTURER.get_or_init(|| Mutex::new(DxgiCapturer::new()))
}

/// Initializes D3D11 + DXGI Desktop Duplication warmly at startup (does NOT count as a user capture).
pub fn warmup_and_get_handles() -> Option<(usize, u64, Vec<usize>)> {
    let mut guard = lock_capturer().lock().unwrap();
    let cap = guard.as_mut()?;
    let res = cap.capture(false)?;
    let texes = res.monitors.iter().map(|m| m.dx_tex).collect();
    Some((res.d3d_device, res.generation, texes))
}

/// Drops the D3D11 device, DXGI output duplications, and snapshot textures to release idle VRAM.
/// Recreated automatically on the next `capture_gpu()` call.
pub fn release_resources() {
    let mut guard = lock_capturer().lock().unwrap();
    *guard = None;
}

pub fn capture_gpu() -> Option<DxgiCaptureResult> {
    let mut guard = lock_capturer().lock().unwrap();
    if guard.is_none() {
        *guard = DxgiCapturer::new();
    }
    guard.as_mut()?.capture(true)
}

pub fn readback_crop_bgra(abs_x0: i32, abs_y0: i32, abs_x1: i32, abs_y1: i32) -> Option<(u32, u32, Vec<u8>)> {
    let mut guard = lock_capturer().lock().unwrap();
    guard.as_mut()?.readback_crop_bgra(abs_x0, abs_y0, abs_x1, abs_y1)
}
