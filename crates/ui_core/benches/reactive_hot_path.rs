use std::{hint::black_box, time::Instant};

use smol_str::SmolStr;
use ui_core::{
    app::Window,
    math::{LogicalSize, ScaleFactor, px},
    reactive::ReactiveRuntime,
    tree::WindowId,
};

fn make_window() -> Window {
    let mut app = ui_core::app::App::new();
    let id: WindowId = app.create_window(
        "bench",
        LogicalSize::new(px(1280.0), px(720.0)),
        ScaleFactor::ONE,
    );
    app.window_mut(id).expect("win");
    Window::new(
        id,
        "bench",
        LogicalSize::new(px(1280.0), px(720.0)),
        ScaleFactor::ONE,
    )
}

fn bench(name: &str, iters: u64, mut f: impl FnMut(u64)) {
    for i in 0..1_000u64 {
        f(i);
    }
    let t0 = Instant::now();
    for i in 0..iters {
        f(i);
    }
    let dt = t0.elapsed();
    let ns_per_op = dt.as_nanos() as f64 / iters as f64;
    let mops = 1_000.0 / ns_per_op.max(1e-9);
    println!("{name:<42} {ns_per_op:>8.2} ns/op  ({mops:>7.2} M ops/s)");
}

fn main() {
    let mut win = make_window();

    {
        let mut rt = ReactiveRuntime::new();
        let sig = rt.create_signal(0usize);
        let acc = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let a = std::rc::Rc::clone(&acc);
        rt.create_effect(&mut win, None, move |rt, _| {
            a.set(*rt.read(sig).unwrap());
        });
        bench("signal_write_flush_1_static_effect", 2_000_000, |i| {
            rt.write(sig, black_box(i as usize));
            rt.flush(&mut win);
        });
        black_box(acc.get());
    }

    {
        let mut rt = ReactiveRuntime::new();
        let sig = rt.create_signal(0usize);
        let acc = std::rc::Rc::new(std::cell::Cell::new(0usize));
        for _ in 0..100 {
            let a = std::rc::Rc::clone(&acc);
            rt.create_effect(&mut win, None, move |rt, _| {
                a.set(a.get().wrapping_add(*rt.read(sig).unwrap()));
            });
        }
        bench("signal_fanout_100_static_effects", 50_000, |i| {
            rt.write(sig, black_box(i as usize));
            rt.flush(&mut win);
        });
        black_box(acc.get());
    }

    {
        let mut rt = ReactiveRuntime::new();
        let sigs: Vec<_> = (0..100).map(|i| rt.create_signal(i as usize)).collect();
        let s_clone = sigs.clone();
        let acc = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let a = std::rc::Rc::clone(&acc);
        rt.create_effect(&mut win, None, move |rt, _| {
            let mut sum = 0usize;
            for &s in &s_clone {
                sum += *rt.read(s).unwrap();
            }
            a.set(sum);
        });
        bench("diamond_100_signals_batch_dedup", 50_000, |i| {
            let base = black_box(i as usize);
            rt.batch_flush(&mut win, |rt| {
                for (k, &s) in sigs.iter().enumerate() {
                    rt.write(s, base + k);
                }
            });
        });
        black_box(acc.get());
    }

    {
        let mut rt = ReactiveRuntime::new();
        let sig = rt.create_signal(0.0f32);
        let txt = rt.create_signal(SmolStr::new_static("BTC"));
        let tx = rt.tx();
        let acc = std::rc::Rc::new(std::cell::Cell::new(0.0f32));
        let a = std::rc::Rc::clone(&acc);
        rt.create_effect(&mut win, None, move |rt, _| {
            let v = *rt.read(sig).unwrap();
            let _ = rt.read(txt).unwrap();
            a.set(v);
        });
        bench("reactive_tx_inline_scalar_write_flush", 1_000_000, |i| {
            tx.write(sig, black_box(i as f32));
            rt.flush(&mut win);
        });
        black_box(acc.get());
    }

    {
        let mut rt = ReactiveRuntime::new();
        let cond = rt.create_signal(true);
        let s1 = rt.create_signal(1usize);
        let s2 = rt.create_signal(2usize);
        let acc = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let a = std::rc::Rc::clone(&acc);
        rt.create_effect(&mut win, None, move |rt, _| {
            let v = if *rt.read(cond).unwrap() {
                *rt.read(s1).unwrap()
            } else {
                *rt.read(s2).unwrap()
            };
            a.set(v);
        });
        bench("dynamic_branch_relink_toggle", 1_000_000, |i| {
            rt.write(cond, (i & 1) == 0);
            rt.flush(&mut win);
        });
        black_box(acc.get());
    }

    {
        let mut rt = ReactiveRuntime::new();
        bench("scope_create_100_effects_and_dispose", 2_000, |i| {
            let sc = rt.create_scope(None);
            let sig = rt.create_signal_scoped(i as usize, Some(sc));
            for _ in 0..100 {
                rt.create_effect(&mut win, Some(sc), move |rt, _| {
                    black_box(*rt.read(sig).unwrap());
                });
            }
            rt.dispose_scope(sc);
        });
        assert_eq!(rt.live_link_count(), 0);
    }
}
