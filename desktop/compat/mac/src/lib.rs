//! 私有 `mac` 宏兼容包。
//!
//! 仅依据 `html5ever`、`xml5ever`、`tendril`、`futf` 直接调用方的实际用例
//! 独立实现所需宏，不读取或复制上游 `mac` 源文件。

/// 条件为真时格式化文本，否则借用静态短消息。
///
/// 返回 `Cow<'static, str>`：条件只求值一次；为真时返回 `Cow::Owned` 且不求值
/// 短消息，为假时返回 `Cow::Borrowed` 且不求值格式化参数。
#[macro_export]
macro_rules! format_if {
    ($cond:expr, $short:expr, $fmt:literal $(, $arg:expr)* $(,)?) => {
        if $cond {
            ::std::borrow::Cow::Owned(::std::format!($fmt $(, $arg)*))
        } else {
            ::std::borrow::Cow::Borrowed($short)
        }
    };
}

/// 对 `Option` 解包，遇到 `None` 时求值回退表达式并提前返回。
///
/// `$option` 只求值一次；`Some` 时直接返回内部值且不求值 `$fallback`；
/// `None` 时只求值一次 `$fallback` 并执行 `return`。
#[macro_export]
macro_rules! unwrap_or_return {
    ($option:expr, $fallback:expr $(,)?) => {
        match $option {
            ::std::option::Option::Some(__mac_value) => __mac_value,
            ::std::option::Option::None => return $fallback,
        }
    };
}

/// 将 token 序列作为表达式原样展开。
#[doc(hidden)]
#[macro_export]
macro_rules! _tt_as_expr_hack {
    ($($tt:tt)*) => {
        $($tt)*
    };
}

/// 生成一个比较表达式结果的单元测试函数。
#[macro_export]
macro_rules! test_eq {
    ($name:ident, $left:expr, $right:expr $(,)?) => {
        #[test]
        fn $name() {
            ::std::assert_eq!($left, $right);
        }
    };
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::cell::Cell;

    #[test]
    fn format_if_false_borrows_short_without_evaluating_format_args() {
        let cond_evals = Cell::new(0);
        let short_evals = Cell::new(0);
        let arg_evals = Cell::new(0);

        let cond = || {
            cond_evals.set(cond_evals.get() + 1);
            false
        };
        let short = || {
            short_evals.set(short_evals.get() + 1);
            "Bad character"
        };
        let arg = || {
            arg_evals.set(arg_evals.get() + 1);
            "unexpected"
        };

        let msg: Cow<'static, str> = format_if!(cond(), short(), "Saw {} in state {:?}", arg(), 3);

        assert_eq!(cond_evals.get(), 1);
        assert_eq!(short_evals.get(), 1);
        assert_eq!(arg_evals.get(), 0);
        assert!(matches!(msg, Cow::Borrowed("Bad character")));
    }

    #[test]
    fn format_if_true_owns_formatted_text_without_evaluating_short() {
        let cond_evals = Cell::new(0);
        let short_evals = Cell::new(0);
        let arg_evals = Cell::new(0);

        let cond = || {
            cond_evals.set(cond_evals.get() + 1);
            true
        };
        let short = || {
            short_evals.set(short_evals.get() + 1);
            "Bad character"
        };
        let arg = || {
            arg_evals.set(arg_evals.get() + 1);
            0x1F600u32
        };

        let msg: Cow<'static, str> = format_if!(
            cond(),
            short(),
            "Invalid numeric character reference value 0x{:06X}",
            arg()
        );

        assert_eq!(cond_evals.get(), 1);
        assert_eq!(short_evals.get(), 0);
        assert_eq!(arg_evals.get(), 1);
        assert!(matches!(msg, Cow::Owned(_)));
        assert_eq!(
            msg.as_ref(),
            "Invalid numeric character reference value 0x01F600"
        );
    }

    #[test]
    fn format_if_handles_zero_args_and_trailing_comma() {
        let borrowed: Cow<'static, str> = format_if!(false, "Unexpected EOF", "Saw EOF",);
        assert!(matches!(borrowed, Cow::Borrowed("Unexpected EOF")));

        let owned: Cow<'static, str> = format_if!(true, "Unexpected EOF", "Saw EOF",);
        assert!(matches!(owned, Cow::Owned(_)));
        assert_eq!(owned.as_ref(), "Saw EOF");
    }

    #[test]
    fn unwrap_or_return_evaluates_some_once_and_skips_fallback() {
        let opt_evals = Cell::new(0);
        let fallback_evals = Cell::new(0);

        let option = || {
            opt_evals.set(opt_evals.get() + 1);
            Some((3u8, true))
        };
        let fallback = || {
            fallback_evals.set(fallback_evals.get() + 1);
            ()
        };

        let (value, flag) = unwrap_or_return!(option(), fallback());

        assert_eq!(opt_evals.get(), 1);
        assert_eq!(fallback_evals.get(), 0);
        assert_eq!((value, flag), (3, true));
    }

    #[test]
    fn unwrap_or_return_evaluates_none_and_fallback_once() {
        let opt_evals = Cell::new(0);
        let fallback_evals = Cell::new(0);

        fn run(opt_evals: &Cell<usize>, fallback_evals: &Cell<usize>) -> &'static str {
            let option = || {
                opt_evals.set(opt_evals.get() + 1);
                None::<u8>
            };
            let fallback = || {
                fallback_evals.set(fallback_evals.get() + 1);
                "stopped"
            };
            let _ = unwrap_or_return!(option(), fallback());
            "continued"
        }

        assert_eq!(run(&opt_evals, &fallback_evals), "stopped");
        assert_eq!(opt_evals.get(), 1);
        assert_eq!(fallback_evals.get(), 1);
    }

    #[test]
    fn unwrap_or_return_supports_blocks_and_tail_expressions() {
        fn block_value(opt: Option<u8>) -> i32 {
            let _ = unwrap_or_return!(opt, {
                let fallback = 42;
                fallback
            });
            0
        }
        assert_eq!(block_value(Some(1)), 0);
        assert_eq!(block_value(None), 42);

        fn block_unit(opt: Option<u8>, ran: &Cell<usize>) {
            let _ = unwrap_or_return!(opt, {
                ran.set(ran.get() + 1);
            });
        }
        let some_ran = Cell::new(0);
        block_unit(Some(1), &some_ran);
        assert_eq!(some_ran.get(), 0);
        let none_ran = Cell::new(0);
        block_unit(None, &none_ran);
        assert_eq!(none_ran.get(), 1);

        macro_rules! local_get_char {
            ($me:expr, $input:expr) => {
                unwrap_or_return!($me.get_char($input), false)
            };
        }

        struct Tokenizer {
            pending: Option<char>,
        }

        impl Tokenizer {
            fn get_char(&mut self, input: Option<char>) -> Option<char> {
                input.or(self.pending.take())
            }

            fn eat(&mut self, input: Option<char>) -> bool {
                local_get_char!(self, input);
                true
            }
        }

        let mut tokenizer = Tokenizer { pending: None };
        assert!(!tokenizer.eat(None));
        assert!(tokenizer.eat(Some('x')));
    }

    #[test]
    fn tt_as_expr_hack_passes_token_tree_through() {
        assert_eq!(_tt_as_expr_hack!(1 + 2 * 3), 7);
    }

    mod hygiene {
        use std::borrow::Cow as StdCow;

        #[allow(dead_code, non_camel_case_types)]
        struct Some;
        #[allow(dead_code, non_camel_case_types)]
        struct None;
        #[allow(dead_code, non_camel_case_types)]
        struct Cow;
        #[allow(dead_code)]
        fn format() {}

        #[test]
        fn macros_do_not_depend_on_caller_prelude_names() {
            let value = "caller";
            let __mac_value = "caller_mac";

            let borrowed: StdCow<'static, str> = format_if!(false, "short", "value {}", value);
            assert!(matches!(borrowed, StdCow::Borrowed("short")));

            let owned: StdCow<'static, str> = format_if!(true, "short", "value {}", value);
            assert_eq!(owned.as_ref(), "value caller");

            fn unwrap_or_default(opt: ::std::option::Option<i32>) -> i32 {
                unwrap_or_return!(opt, 0)
            }
            assert_eq!(unwrap_or_default(::std::option::Option::Some(11)), 11);
            assert_eq!(unwrap_or_default(::std::option::Option::None), 0);
            assert_eq!(value, "caller");
            assert_eq!(__mac_value, "caller_mac");

            assert_eq!(_tt_as_expr_hack!(1 + 1), 2);
        }
    }

    mod generated {
        test_eq!(compat_test_eq_some, Some(2), Some(2));
        test_eq!(compat_test_eq_none, None::<u8>, None);
    }
}
