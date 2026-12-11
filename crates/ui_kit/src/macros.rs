macro_rules! setters {
    () => {};
    (const $name:ident : $ty:ty ; $($rest:tt)*) => {
        pub const fn $name(mut self, value: $ty) -> Self { self.$name = value; self }
        setters!($($rest)*);
    };
    (const_some $name:ident : $ty:ty ; $($rest:tt)*) => {
        pub const fn $name(mut self, value: $ty) -> Self { self.$name = Some(value); self }
        setters!($($rest)*);
    };
    (val $name:ident : $ty:ty ; $($rest:tt)*) => {
        pub fn $name(mut self, value: $ty) -> Self { self.$name = value; self }
        setters!($($rest)*);
    };
    (into $name:ident : $ty:ty ; $($rest:tt)*) => {
        pub fn $name(mut self, value: impl Into<$ty>) -> Self { self.$name = value.into(); self }
        setters!($($rest)*);
    };
    (into_some $name:ident : $ty:ty ; $($rest:tt)*) => {
        pub fn $name(mut self, value: impl Into<$ty>) -> Self { self.$name = Some(value.into()); self }
        setters!($($rest)*);
    };
}

macro_rules! widget_struct {
    (
        $(#[$meta:meta])*
        pub struct $name:ident $(<$lt:lifetime>)? { $($f:ident : $t:ty = $def:expr),* $(,)? }
        const new($($arg:ident : $at:ty => $af:ident : $ft:ty = $ae:expr),* $(,)?)
        setters { $($s:tt)* }
    ) => {
        widget_struct!(@def $(#[$meta])* $name $(<$lt>)? ($($af : $ft),*) ($($f : $t),*));
        impl $(<$lt>)? $name $(<$lt>)? {
            pub const fn new($($arg: $at),*) -> Self { Self { $($af: $ae,)* $($f: $def,)* } }
            setters! { $($s)* }
        }
    };
    (
        $(#[$meta:meta])*
        pub struct $name:ident $(<$lt:lifetime>)? { $($f:ident : $t:ty = $def:expr),* $(,)? }
        new($($arg:ident : $at:ty => $af:ident : $ft:ty = $ae:expr),* $(,)?)
        setters { $($s:tt)* }
    ) => {
        widget_struct!(@def $(#[$meta])* $name $(<$lt>)? ($($af : $ft),*) ($($f : $t),*));
        impl $(<$lt>)? $name $(<$lt>)? {
            pub fn new($($arg: $at),*) -> Self { Self { $($af: $ae,)* $($f: $def,)* } }
            setters! { $($s)* }
        }
    };
    (@def $(#[$meta:meta])* $name:ident $(<$lt:lifetime>)? ($($af:ident : $ft:ty),*) ($($f:ident : $t:ty),*)) => {
        $(#[$meta])*
        pub struct $name $(<$lt>)? { $(pub $af: $ft,)* $(pub $f: $t,)* }
    };
}

macro_rules! mount_opt {
    (@m $ret:ty, $cb:path, |$c:ident| $wrap:expr) => {
        pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> $ret {
            self.mount_boxed(ctx, parent, None)
        }
        pub fn mount_with(&self, ctx: &mut UiContext<'_>, parent: NodeId, $c: impl $cb + 'static) -> $ret {
            self.mount_boxed(ctx, parent, Some($wrap))
        }
    };
    (box $ret:ty, $cb:path) => { mount_opt!(@m $ret, $cb, |c| Box::new(c)); };
    (rc $ret:ty, $cb:path) => { mount_opt!(@m $ret, $cb, |c| Rc::new(RefCell::new(c))); };
    (req_box $ret:ty, $cb:path) => {
        pub fn mount_with(&self, ctx: &mut UiContext<'_>, parent: NodeId, cb: impl $cb + 'static) -> $ret {
            self.mount_boxed(ctx, parent, Box::new(cb))
        }
    };
}

macro_rules! fwd_fn {
    ($pub_name:ident $(<$($g:ident),*>)? ($($p:ident : $pt:ty),*) -> $ret:ty $(where $($w:tt)*)? => $inner:ident ($($arg:expr),*)) => {
        pub fn $pub_name $(<$($g),*>)? (&self, $($p: $pt),*) -> $ret $(where $($w)*)? {
            self.$inner($($arg),*)
        }
    };
}
