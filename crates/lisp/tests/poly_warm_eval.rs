#![forbid(unsafe_code)]
//! End-to-end checks at the Lisp host boundary across both warm-up thresholds.

#[cfg(feature = "vm")]
#[test]
fn warm_eval_preserves_exact_results_and_host_state() {
    let mut engine = lisp::Engine::new().expect("boot");
    let checked = engine
        .eval_printed(
            r#"(let ((cube (byte-compile (lambda (x) (* x x x))))
                 (sum (byte-compile (lambda (a b c d e) (+ a b c d e))))
                 (i 0))
             (while (< i 128)
               (unless (= (funcall cube 1000000000) 1000000000000000000000000000)
                 (error "lost integer precision at %d" i))
               (unless (= (funcall sum 1 2 3 4 i) (+ i 10))
                 (error "bad argument frame at %d" i))
               (setq i (1+ i)))
             i)"#,
        )
        .expect("bytecode calls");
    assert_eq!(checked, "128");

    engine.eval_js("let steps = 0;").expect("initialize");
    for i in 1..=128 {
        assert_eq!(
            engine
                .eval_js("steps = steps + 1; steps;")
                .expect("increment"),
            i.to_string()
        );
        assert_eq!(
            engine.eval_ts("(40 as number) + 2;").expect("type erasure"),
            "42"
        );
    }
}
