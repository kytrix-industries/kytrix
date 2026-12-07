use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use windows::Win32::{
    Foundation::{HWND, LPARAM},
    UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, SendMessageW, WM_ENTERSIZEMOVE, WM_SIZE,
    },
};

use crate::{
    app::App,
    interaction::{AnimationSpec, AnimationTarget, Easing},
    math::{LogicalRect, px},
    node::builder::NodeBuilder,
    paint::{color::Color, style::PaintSpec},
    platform::{
        dispatcher::{Dispatcher, UserTask, WM_APP_COMPOSITION_WAKE, WM_APP_FRAME_WAKE},
        windows::window::{NativeWindow, test_a11y_epoch},
    },
    window::{WindowId, WindowOptions},
};

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

fn encoded_client(width: u16, height: u16) -> isize {
    (((height as u32) << 16) | width as u32) as isize
}

struct Fixture {
    app: Rc<RefCell<App>>,
    dispatcher: Arc<Dispatcher>,
    _native: NativeWindow,
    hwnd: HWND,
    id: WindowId,
}

fn fixture(runtime: &tokio::runtime::Runtime, attach: bool) -> Fixture {
    let mut app = App::new(runtime.handle().clone());
    app.use_engine_clock();
    let options = WindowOptions::default();
    let id = app.create_window(options.clone());
    let dispatcher = app.dispatcher();
    let app = Rc::new(RefCell::new(app));
    let native = NativeWindow::create(
        id,
        &options,
        None,
        Arc::clone(&dispatcher),
        Some(&app),
        test_a11y_epoch(),
    )
    .expect("NativeWindow::create");
    let hwnd = HWND(native.hwnd_raw() as *mut core::ffi::c_void);
    if attach {
        dispatcher.attach(hwnd.0 as isize);
    }
    Fixture {
        app,
        dispatcher,
        _native: native,
        hwnd,
        id,
    }
}

struct DueWork {
    completions: Rc<Cell<u32>>,
    timer_fired: Rc<Cell<u32>>,
}

fn arm_due_work(fixture: &Fixture) -> DueWork {
    let completions = Rc::new(Cell::new(0));
    let timer_fired = Rc::new(Cell::new(0));
    let mut app = fixture.app.borrow_mut();
    let node = {
        let root = app.window(fixture.id).expect("window").tree().root();
        let tree = app.window_mut(fixture.id).expect("window").tree_mut();
        NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)))
            .paint(PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            })
            .build(tree, root)
            .expect("node")
    };
    let counter = Rc::clone(&completions);
    app.on_animation_complete(move |_app, _completion| {
        counter.set(counter.get() + 1);
    });
    let flag = Rc::clone(&timer_fired);
    app.after(fixture.id, Duration::from_millis(40), move |_app| {
        flag.set(flag.get() + 1);
    })
    .expect("timer");
    app.animate(
        fixture.id,
        node,
        AnimationTarget::Opacity(0.5),
        AnimationSpec::tween(Duration::from_millis(40), Easing::Linear),
    )
    .expect("animate");
    DueWork {
        completions,
        timer_fired,
    }
}

fn freeze_clock_and_wait(fixture: &Fixture) -> Instant {
    let stale = fixture.app.borrow().now();
    std::thread::sleep(Duration::from_millis(80));
    assert_eq!(
        fixture.app.borrow().now(),
        stale,
        "前置：注入的引擎时钟必须停摆（resize 路径之外没有任何同步点）"
    );
    stale
}

fn assert_clock_advanced(fixture: &Fixture, stale: Instant) {
    let advanced = fixture.app.borrow().now().saturating_duration_since(stale);
    assert!(
        advanced >= Duration::from_millis(60),
        "resize 路径必须把停摆的时钟同步到实时时间（只前进 {advanced:?}）"
    );
}

fn frame_index(fixture: &Fixture) -> u32 {
    fixture
        .app
        .borrow()
        .window(fixture.id)
        .expect("window")
        .frame_index()
        .get()
}

fn take_posted_frame_wake(hwnd: HWND) -> bool {
    let mut message = MSG::default();
    loop {
        let has_message =
            unsafe { PeekMessageW(&mut message, Some(hwnd), 0, 0, PM_REMOVE) }.as_bool();
        if !has_message {
            return false;
        }
        if message.message == WM_APP_FRAME_WAKE {
            return true;
        }
    }
}

#[test]
fn a_size_move_resize_syncs_the_clock_and_fires_due_work() {
    let runtime = runtime();
    let fixture = fixture(&runtime, true);
    let due = arm_due_work(&fixture);
    let stale = freeze_clock_and_wait(&fixture);
    assert!(
        fixture.app.borrow().animations_running(fixture.id),
        "前置：注入的动画必须仍在运行（尚未被任何 tick 推进）"
    );
    assert_eq!(due.timer_fired.get(), 0, "前置：定时器尚未到期执行");
    assert_eq!(due.completions.get(), 0, "前置：动画尚未完成");
    let before = frame_index(&fixture);

    unsafe {
        SendMessageW(fixture.hwnd, WM_ENTERSIZEMOVE, None, None);
        SendMessageW(
            fixture.hwnd,
            WM_SIZE,
            None,
            Some(LPARAM(encoded_client(640, 480))),
        );
    }

    let after = frame_index(&fixture);
    assert_eq!(
        after,
        before + 1,
        "WM_SIZE 的模态 resize 帧必须只提交一帧（{before} → {after}）"
    );
    assert_clock_advanced(&fixture, stale);
    assert_eq!(due.timer_fired.get(), 1, "resize 帧必须执行已到期的定时器");
    assert_eq!(due.completions.get(), 1, "resize 帧必须完成已到期的动画");
    assert!(
        !fixture.app.borrow().animations_running(fixture.id),
        "动画完成之后不得仍被登记为运行中"
    );
}

#[test]
fn a_modal_frame_tick_syncs_the_clock_and_fires_due_work() {
    let runtime = runtime();
    let fixture = fixture(&runtime, true);
    let due = arm_due_work(&fixture);
    let stale = freeze_clock_and_wait(&fixture);
    let before = frame_index(&fixture);

    unsafe {
        SendMessageW(fixture.hwnd, WM_ENTERSIZEMOVE, None, None);
    }
    fixture.dispatcher.wake();
    unsafe {
        SendMessageW(fixture.hwnd, WM_APP_FRAME_WAKE, None, None);
    }

    let after = frame_index(&fixture);
    assert_eq!(
        after,
        before + 1,
        "一次模态唤醒必须只提交一帧（{before} → {after}）"
    );
    assert_clock_advanced(&fixture, stale);
    assert_eq!(due.timer_fired.get(), 1, "模态 tick 必须执行已到期的定时器");
    assert_eq!(due.completions.get(), 1, "模态 tick 必须完成已到期的动画");
    assert!(
        !fixture.app.borrow().animations_running(fixture.id),
        "动画完成之后不得仍被登记为运行中"
    );
}

#[test]
fn a_modal_token_tick_syncs_the_clock_and_fires_due_animations() {
    let runtime = runtime();
    let fixture = fixture(&runtime, true);
    let due = arm_due_work(&fixture);
    let stale = freeze_clock_and_wait(&fixture);

    unsafe {
        SendMessageW(fixture.hwnd, WM_ENTERSIZEMOVE, None, None);
        SendMessageW(fixture.hwnd, WM_APP_COMPOSITION_WAKE, None, None);
    }

    assert_clock_advanced(&fixture, stale);
    assert_eq!(
        due.completions.get(),
        1,
        "令牌 tick 必须完成已到期的动画（时钟同步发生在任务/帧之前）"
    );
    assert!(
        !fixture.app.borrow().animations_running(fixture.id),
        "动画完成之后不得仍被登记为运行中"
    );
}

#[test]
fn a_wake_that_could_not_post_recovers_on_attach_and_commits_a_frame() {
    let runtime = runtime();
    let fixture = fixture(&runtime, false);
    let _ = fixture.dispatcher.take_frame_wake();
    let task_ran = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&task_ran);
    let id = fixture.id;
    fixture.dispatcher.push(UserTask::new(move |app| {
        if let Some(window) = app.window_mut(id) {
            window.request_full_repaint();
        }
        flag.store(true, Ordering::Release);
    }));
    assert!(
        fixture.dispatcher.has_pending_wake(),
        "post 失败后合并位必须保留给 drain-then-check"
    );
    assert!(
        !take_posted_frame_wake(fixture.hwnd),
        "未 attach 的窗口目标不可能收到唤醒消息"
    );
    fixture.dispatcher.attach(fixture.hwnd.0 as isize);
    assert!(
        take_posted_frame_wake(fixture.hwnd),
        "attach 必须为挂起的唤醒重投一条消息（否则 attach 前的 wake 永久丢失）"
    );
    let before = frame_index(&fixture);

    unsafe {
        SendMessageW(fixture.hwnd, WM_ENTERSIZEMOVE, None, None);
    }
    let mut message = MSG::default();
    for _ in 0..16 {
        let has_message = unsafe {
            PeekMessageW(
                &mut message,
                Some(fixture.hwnd),
                WM_APP_FRAME_WAKE,
                WM_APP_FRAME_WAKE,
                PM_REMOVE,
            )
        }
        .as_bool();
        if !has_message {
            break;
        }
        unsafe {
            let _ = DispatchMessageW(&message);
        }
    }

    assert!(
        task_ran.load(Ordering::Acquire),
        "恢复投递之后模态 tick 必须执行挂起的任务"
    );
    assert!(
        frame_index(&fixture) > before,
        "恢复投递之后模态 tick 必须提交一帧（{before} → {}）",
        frame_index(&fixture)
    );
    assert!(
        !fixture.dispatcher.has_pending_wake(),
        "恢复后的这一拍必须消费唤醒位"
    );
    assert!(
        fixture.dispatcher.drain_tasks().is_empty(),
        "恢复后的这一拍必须排空任务队列"
    );
}
