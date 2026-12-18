//! 私有 `mac` 兼容包的行为回归。
//!
//! 覆盖 html5ever、xml5ever、tendril、futf 直接调用方实际依赖的宏形态，
//! 包括 `#[macro_use]`、`use mac::...`、惰性求值、单次求值、`Cow`、早返与宏卫生。

#[macro_use]
extern crate mac;

use std::borrow::Cow;

#[test]
fn macro_use_exports_unwrap_or_return() {
    fn check(value: Option<u8>) -> bool {
        let _ = unwrap_or_return!(value, false);
        true
    }

    assert!(check(Some(7)));
    assert!(!check(None));
}

#[test]
fn macro_use_exports_format_if() {
    let msg: Cow<'static, str> = format_if!(false, "short", "value {}", 9);
    assert!(matches!(msg, Cow::Borrowed("short")));
}

mod macro_use_submodule {
    #[test]
    fn macros_are_visible_in_child_module() {
        fn check(value: Option<u8>) -> bool {
            let _ = unwrap_or_return!(value, false);
            true
        }

        assert!(check(Some(3)));
        assert!(!check(None));
    }
}

mod path_imports {
    use mac::{_tt_as_expr_hack, format_if, unwrap_or_return};
    use std::borrow::Cow;
    use std::cell::Cell;

    #[test]
    fn format_if_false_borrows_short_and_skips_format_args() {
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
    fn format_if_true_owns_formatted_text_and_skips_short() {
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
    fn format_if_supports_zero_args_and_trailing_comma() {
        let borrowed: Cow<'static, str> = format_if!(false, "Unexpected EOF", "Saw EOF",);
        assert!(matches!(borrowed, Cow::Borrowed("Unexpected EOF")));

        let owned: Cow<'static, str> = format_if!(true, "Unexpected EOF", "Saw EOF",);
        assert!(matches!(owned, Cow::Owned(_)));
        assert_eq!(owned.as_ref(), "Saw EOF");
    }

    #[test]
    fn unwrap_or_return_some_evaluates_once_and_skips_fallback() {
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
    fn unwrap_or_return_none_evaluates_once_and_returns_fallback_once() {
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
    fn unwrap_or_return_supports_none_and_block_returns() {
        fn first_byte(bytes: &[u8]) -> Option<u8> {
            let first = *unwrap_or_return!(bytes.first(), None);
            Some(first)
        }
        assert_eq!(first_byte(&[]), None);
        assert_eq!(first_byte(&[9]), Some(9));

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
    }

    #[test]
    fn unwrap_or_return_supports_tail_macro_and_postfix_call() {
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

        fn clone_value(opt: Option<Vec<u8>>) -> Vec<u8> {
            unwrap_or_return!(opt, Vec::new()).clone()
        }
        assert_eq!(clone_value(Some(vec![1, 2])), vec![1, 2]);
        assert!(clone_value(None).is_empty());
    }

    #[test]
    fn tt_as_expr_hack_passes_token_tree_through() {
        let value = _tt_as_expr_hack!(1 + 2 * 3);
        assert_eq!(value, 7);
    }
}

mod hygiene {
    use mac::{_tt_as_expr_hack, format_if, unwrap_or_return};
    use std::borrow::Cow as StdCow;

    #[allow(dead_code, non_camel_case_types)]
    struct Some;
    #[allow(dead_code, non_camel_case_types)]
    struct None;
    #[allow(dead_code, non_camel_case_types)]
    struct Cow;
    #[allow(dead_code)]
    struct Option;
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

        let passed = _tt_as_expr_hack!(1 + 1);
        assert_eq!(passed, 2);
    }
}

mod tt_import_only {
    #[allow(unused_imports)]
    use mac::_tt_as_expr_hack;
}

mod test_eq_import {
    use mac::test_eq;

    test_eq!(compat_test_eq_some, Some(2), Some(2));
    test_eq!(compat_test_eq_none, None::<u8>, None);
}
