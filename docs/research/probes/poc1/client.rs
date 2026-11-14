use std::{
    env,
    fs::File,
    io::{self, BufWriter, Read, Write},
    os::unix::net::UnixStream,
    time::{Duration, Instant},
};
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Entry {
    wid: u32,
    reserved: u32,
    t: [f64; 6],
}
#[repr(C)]
struct Request {
    magic: u32,
    command: u32,
    count: u32,
    method: u32,
    operation: u32,
    target: u32,
    relative: u32,
    owner_pid: u32,
    value: [f64; 8],
    entries: [Entry; 20],
}
#[repr(C)]
#[derive(Default)]
struct Response {
    magic: u32,
    status: i32,
    dock_pid: i32,
    count: i32,
    build_ns: f64,
    commit_ns: f64,
    service_ns: f64,
    state: [f64; 16],
    tags: u64,
}
#[repr(C)]
#[derive(Default)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}
unsafe extern "C" {
    fn SLSMainConnectionID() -> i32;
    fn SLSGetWindowBounds(cid: i32, wid: u32, rect: *mut Rect) -> i32;
    fn poc_run_displaylink(
        seconds: f64,
        callback: extern "C" fn(*mut std::ffi::c_void, f64, f64, f64),
        context: *mut std::ffi::c_void,
    ) -> i32;
    fn poc_cpu_ns(pid: i32) -> f64;
}
impl Request {
    fn new(command: u32) -> Self {
        Self {
            magic: 0x4d475031,
            command,
            count: 0,
            method: 0,
            operation: 0,
            target: 0,
            relative: 0,
            owner_pid: 0,
            value: [0.; 8],
            entries: [Entry::default(); 20],
        }
    }
}
fn send(s: &mut UnixStream, q: &Request) -> io::Result<Response> {
    // Both peers are local Darwin/arm64, using checked C repr and fixed lengths.
    let bytes = unsafe {
        std::slice::from_raw_parts(q as *const _ as *const u8, std::mem::size_of::<Request>())
    };
    s.write_all(bytes)?;
    let mut r = Response::default();
    let bytes = unsafe {
        std::slice::from_raw_parts_mut(&mut r as *mut _ as *mut u8, std::mem::size_of::<Response>())
    };
    s.read_exact(bytes)?;
    if r.magic != 0x4d475031 || r.status != 0 {
        return Err(io::Error::other(format!(
            "protocol/status {} magic {}",
            r.status, r.magic
        )));
    }
    Ok(r)
}
struct Sample {
    ts: f64,
    target: f64,
    now: f64,
    interval: f64,
    read_ns: f64,
    calc_ns: f64,
    rtt_ns: f64,
    build_ns: f64,
    commit_ns: f64,
    service_ns: f64,
    total_ns: f64,
}
struct Context {
    stream: UnixStream,
    q: Request,
    cid: i32,
    mode: i32,
    start: Instant,
    last: f64,
    samples: Vec<Sample>,
    error: Option<String>,
    rects: [Rect; 20],
}
extern "C" fn frame(c: *mut std::ffi::c_void, ts: f64, target: f64, now: f64) {
    let c = unsafe { &mut *c.cast::<Context>() };
    if c.error.is_some() {
        return;
    }
    let t0 = Instant::now();
    let interval = if c.last == 0. { 0. } else { ts - c.last };
    c.last = ts;
    let mut read_ns = 0.;
    let mut calc_ns = 0.;
    let mut rtt_ns = 0.;
    let mut r = Response::default();
    if c.mode >= 0 {
        for i in 0..20 {
            let err = unsafe { SLSGetWindowBounds(c.cid, c.q.entries[i].wid, &mut c.rects[i]) };
            if err != 0 {
                c.error = Some(format!("SLSGetWindowBounds {err}"));
                return;
            }
        }
        read_ns = t0.elapsed().as_nanos() as f64;
        let phase = c.start.elapsed().as_secs_f64() * std::f64::consts::TAU;
        // Recompute from each window's freshly queried real geometry every frame.
        for i in 0..20 {
            let b = &c.rects[i];
            let scale = 1.0 / (0.94 + 0.025 * (phase + i as f64 * 0.15).sin());
            let dx = 12. * phase.sin();
            let dy = 8. * phase.cos();
            c.q.entries[i].t = [
                scale,
                0.,
                0.,
                scale,
                -(b.x + dx) * scale,
                -(b.y + dy) * scale,
            ];
        }
        calc_ns = t0.elapsed().as_nanos() as f64 - read_ns;
        let ti = Instant::now();
        match send(&mut c.stream, &c.q) {
            Ok(v) => r = v,
            Err(e) => {
                c.error = Some(e.to_string());
                return;
            }
        }
        rtt_ns = ti.elapsed().as_nanos() as f64;
    }
    let total_ns = t0.elapsed().as_nanos() as f64;
    c.samples.push(Sample {
        ts,
        target,
        now,
        interval,
        read_ns,
        calc_ns,
        rtt_ns,
        build_ns: r.build_ns,
        commit_ns: r.commit_ns,
        service_ns: r.service_ns,
        total_ns,
    });
}
fn run() -> io::Result<()> {
    let args: Vec<String> = env::args().collect();
    if args.len() != 7 {
        return Err(io::Error::other(
            "client socket ids.txt fixture-pid mode output.csv seconds",
        ));
    }
    assert_eq!(std::mem::size_of::<Request>(), 1216);
    assert_eq!(std::mem::size_of::<Response>(), 176);
    let mut stream = UnixStream::connect(&args[1])?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let ids: Vec<u32> = std::fs::read_to_string(&args[2])?
        .split_whitespace()
        .map(|s| s.parse().unwrap())
        .collect();
    if ids.len() != 20 {
        return Err(io::Error::other("requires exactly 20 fixture windows"));
    }
    let mode: i32 = args[4].parse().unwrap();
    let mut q = Request::new(1);
    q.owner_pid = args[3].parse().unwrap();
    q.count = 20;
    for (i, &wid) in ids.iter().enumerate() {
        q.entries[i].wid = wid;
    }
    if mode < 0 {
        q.command = 0;
    }
    let dock = send(&mut stream, &q)?.dock_pid;
    let mut ping = BufWriter::new(File::create(format!("{}.ping.csv", args[5]))?);
    writeln!(ping, "rtt_ns")?;
    for _ in 0..1000 {
        let t = Instant::now();
        send(&mut stream, &Request::new(0))?;
        writeln!(ping, "{}", t.elapsed().as_nanos())?;
    }
    ping.flush()?;
    q.command = 2;
    q.method = mode.max(0) as u32;
    let mut c = Context {
        stream,
        q,
        cid: unsafe { SLSMainConnectionID() },
        mode,
        start: Instant::now(),
        last: 0.,
        samples: Vec::with_capacity(3000),
        error: None,
        rects: std::array::from_fn(|_| Rect::default()),
    };
    // Warm up the SLS/IPC paths before the timed displayLink period.
    for _ in 0..60 {
        frame((&mut c as *mut Context).cast(), 0., 0., 0.);
    }
    c.samples.clear();
    c.last = 0.;
    c.start = Instant::now();
    let self_cpu = unsafe { poc_cpu_ns(std::process::id() as i32) };
    let dock_cpu = unsafe { poc_cpu_ns(dock) };
    let t = Instant::now();
    let result = unsafe {
        poc_run_displaylink(
            args[6].parse().unwrap(),
            frame,
            (&mut c as *mut Context).cast(),
        )
    };
    let wall = t.elapsed().as_secs_f64();
    let client_pct = (unsafe { poc_cpu_ns(std::process::id() as i32) } - self_cpu) / wall / 1e7;
    let dock_pct = (unsafe { poc_cpu_ns(dock) } - dock_cpu) / wall / 1e7;
    let reset = if mode < 0 {
        Ok(Response::default())
    } else {
        send(&mut c.stream, &Request::new(4))
    };
    let mut f = BufWriter::new(File::create(&args[5])?);
    writeln!(
        f,
        "timestamp,target_timestamp,callback_now,interval_s,read_ns,calc_ns,rtt_ns,build_ns,commit_ns,service_ns,total_ns"
    )?;
    for s in &c.samples {
        writeln!(
            f,
            "{:.9},{:.9},{:.9},{:.9},{:.0},{:.0},{:.0},{:.3},{:.3},{:.3},{:.0}",
            s.ts,
            s.target,
            s.now,
            s.interval,
            s.read_ns,
            s.calc_ns,
            s.rtt_ns,
            s.build_ns,
            s.commit_ns,
            s.service_ns,
            s.total_ns
        )?;
    }
    f.flush()?;
    println!(
        "mode={mode} samples={} wall_s={wall:.6} client_cpu_pct={client_pct:.4} dock_cpu_pct={dock_pct:.4} displaylink_result={result} error={:?} restore={:?}",
        c.samples.len(),
        c.error,
        reset.as_ref().map(|_| ())
    );
    if let Some(e) = c.error {
        return Err(io::Error::other(e));
    }
    if result != 0 {
        return Err(io::Error::other("displaylink failed"));
    }
    reset?;
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1)
    }
}
