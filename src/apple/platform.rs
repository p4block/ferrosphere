//! Small, render-thread-only adapters for the Intel macOS ABI.
use glam::{Mat4, Vec3};
use std::{
    cell::{Cell, RefCell},
    ffi::{CStr, c_char, c_void},
};

#[repr(C, align(16))]
struct Matrix([f32; 16]);

static IDENTITY: Matrix = Matrix(Mat4::IDENTITY.to_cols_array());
static ZERO: Matrix = Matrix([0.; 16]);

struct Stack(Vec<Mat4>);

thread_local! {
    static CLOCK: Cell<u64> = const { Cell::new(0) };
    static SEED: Cell<u32> = const { Cell::new(1) };
    // Two GLK stacks: projection and model-view. Their addresses are
    // exposed to the renderer and must stay stable even as the list grows.
    #[allow(clippy::vec_box)]
    static STACKS: RefCell<Vec<Box<Stack>>> = const { RefCell::new(Vec::new()) };
}

pub fn time(seconds: f64) {
    CLOCK.set((seconds * 1e9).round() as u64);
}

pub extern "C" fn seed(value: u32) {
    SEED.set(value.max(1));
}

extern "C" fn random() -> i32 {
    let n = (u64::from(SEED.get()) * 16807 % 2147483647) as u32;
    SEED.set(n.max(1));
    n as i32
}
extern "C" fn now() -> u64 {
    CLOCK.get()
}
extern "C" fn timebase(info: &mut [u32; 2]) -> i32 {
    *info = [1, 1];
    0
}

extern "C" fn create_stack(_allocator: *const c_void) -> *mut Stack {
    let mut stack = Box::new(Stack(vec![Mat4::IDENTITY]));
    let ptr: *mut Stack = &mut *stack;
    STACKS.with_borrow_mut(|s| s.push(stack));
    ptr
}

extern "C" fn release(object: *const c_void) {
    // CoreFoundation releases only the two GLK stacks and borrowed host
    // track records in this path. The latter are owned by the Rust host.
    STACKS.with_borrow_mut(|stacks| {
        stacks.retain(|v| !std::ptr::eq::<c_void>((&**v as *const Stack).cast(), object));
    });
}

extern "C" fn get(stack: &Stack) -> Matrix {
    Matrix(stack.0.last().unwrap().to_cols_array())
}
extern "C" fn load(stack: &mut Stack, matrix: Matrix) {
    *stack.0.last_mut().unwrap() = Mat4::from_cols_array(&matrix.0);
}
extern "C" fn push(stack: &mut Stack) {
    stack.0.push(*stack.0.last().unwrap());
}
extern "C" fn pop(stack: &mut Stack) {
    if stack.0.len() > 1 {
        stack.0.pop();
    }
}
extern "C" fn size(stack: &Stack) -> usize {
    stack.0.len()
}
extern "C" fn rotate_x(stack: &mut Stack, radians: f32) {
    *stack.0.last_mut().unwrap() *= Mat4::from_rotation_x(radians);
}
extern "C" fn rotate_y(stack: &mut Stack, radians: f32) {
    *stack.0.last_mut().unwrap() *= Mat4::from_rotation_y(radians);
}
extern "C" fn rotate_z(stack: &mut Stack, radians: f32) {
    *stack.0.last_mut().unwrap() *= Mat4::from_rotation_z(radians);
}
extern "C" fn scale(stack: &mut Stack, x: f32, y: f32, z: f32) {
    *stack.0.last_mut().unwrap() *= Mat4::from_scale(Vec3::new(x, y, z));
}
extern "C" fn translate(stack: &mut Stack, x: f32, y: f32, z: f32) {
    *stack.0.last_mut().unwrap() *= Mat4::from_translation(Vec3::new(x, y, z));
}

#[repr(C)]
struct Pair(f32, f32);
extern "C" fn sincos(v: f32) -> Pair {
    Pair(v.sin(), v.cos())
}

extern "C" fn sysctl(
    key: *const c_char,
    output: &mut i32,
    len: &mut usize,
    _: *const c_void,
    _: usize,
) -> i32 {
    // SAFETY: this is called with the service's static C string.
    if unsafe { CStr::from_ptr(key) } == c"hw.optional.sse3" && *len == 4 {
        *output = 1;
        0
    } else {
        -1
    }
}
extern "C" fn data_length(_: *const c_void) -> usize {
    std::mem::size_of::<super::RenderData>()
}
extern "C" fn identity(arg: *const c_void) -> *const c_void {
    arg
}
// GCD dispatch_apply is synchronous. Four independent particle jobs
// use the blocks ABI. They can run in order on the render thread.
#[repr(C)]
struct Block {
    isa: *const c_void,
    flags: u32,
    reserved: u32,
    invoke: unsafe extern "C" fn(*const Block, usize),
}
extern "C" fn apply(count: usize, _: *const c_void, block: *const Block) {
    for index in 0..count {
        unsafe {
            ((*block).invoke)(block, index);
        }
    }
}

extern "C" fn nil() -> usize {
    0
}
extern "C" fn unsupported() -> ! {
    eprintln!("VisualizerService requested an unsupported macOS function");
    std::process::abort()
}

pub(super) fn globals() -> [(usize, usize); 10] {
    let zero = std::ptr::addr_of!(ZERO) as usize;
    let id = std::ptr::addr_of!(IDENTITY) as usize;
    [
        (0x137010, zero),
        (0x137018, zero),
        (0x137020, zero),
        (0x137028, zero),
        (0x137030, id),
        (0x137830, id),
        (0x1377f0, zero),
        (0x137878, nil as *const () as usize), // No ObjC cover art controller
        (0x137888, nil as *const () as usize),
        (0x137890, identity as *const () as usize),
    ]
}

pub(super) fn import(name: &str) -> usize {
    let p = match name {
        "GLKMatrixStackCreate" => create_stack as *const (),
        "GLKMatrixStackGetMatrix4" => get as *const (),
        "GLKMatrixStackLoadMatrix4" => load as *const (),
        "GLKMatrixStackPush" => push as *const (),
        "GLKMatrixStackPop" => pop as *const (),
        "GLKMatrixStackSize" => size as *const (),
        "GLKMatrixStackRotateX" => rotate_x as *const (),
        "GLKMatrixStackRotateY" => rotate_y as *const (),
        "GLKMatrixStackRotateZ" => rotate_z as *const (),
        "GLKMatrixStackScale" => scale as *const (),
        "GLKMatrixStackTranslate" => translate as *const (),
        "__sincosf_stret" => sincos as *const (),
        "mach_absolute_time" => now as *const (),
        "mach_timebase_info" => timebase as *const (),
        "sysctlbyname" => sysctl as *const (),
        "CFDataGetBytePtr" | "CFRetain" | "objc_retainAutoreleasedReturnValue" => {
            identity as *const ()
        }
        "CFDataGetLength" => data_length as *const (),
        "CFRelease" => release as *const (),
        // Help and album graphics are drawn by the Linux window.
        "CGColorSpaceCreateDeviceRGB" | "CGBitmapContextCreate" | "CGColorSpaceRelease" => {
            nil as *const ()
        }
        "dispatch_get_global_queue" => nil as *const (),
        "dispatch_apply" => apply as *const (),
        "rand" => random as *const (),
        "srand" => seed as *const (),
        "__bzero" => unsafe {
            libc::dlsym(libc::RTLD_DEFAULT, c"bzero".as_ptr())
                .cast_const()
                .cast()
        },
        _ => unsupported as *const (),
    };
    p as usize
}
