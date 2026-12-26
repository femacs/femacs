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

#[cfg(feature = "vm")]
#[test]
fn affine_callbacks_validate_live_constants_and_leave_other_modes_alone() {
    let mut engine = lisp::Engine::new().expect("boot");
    let value = engine.eval_printed(
        r#"(let ((f (byte-compile (lambda (x) (+ (* x 7) 11))))
                 (g (byte-compile (lambda (x y) (- (+ (* x 5) 4) (* 3 y))))))
             (poly-engine-mode "poly_full")
             (unless (equal (mapcar f '(0 1 -2 4)) '(11 18 -3 39)) (error "initial"))
             (unless (= (funcall g 4 6) 6) (error "two inputs"))
             (let ((v (aref f 2)))
               (aset v (if (equal (aref v 0) 7) 0 1) -9))
             (unless (= (funcall f 4) -25) (error "stale constant"))
             (unless (= (funcall f 0.5) 6.5) (error "float fallback"))
             (unless (= (funcall f 1000000001) -8999999998) (error "large input"))
             (poly-stats))"#,
    ).expect("specialized callbacks");
    let json: String = serde_json::from_str(&value).expect("printed JSON string");
    let stats: serde_json::Value = serde_json::from_str(&json).expect("runtime counters");
    let count = stats["elc_affine_runs"].as_u64().expect("affine counter");
    assert!(count >= 6, "{stats}");
    assert!(stats["elc_watchpoint_invalidations"].as_u64().expect("invalidation") > 0);
    let legacy = engine.eval_printed(
        r#"(progn (poly-engine-mode "legacy")
                  (unless (= (funcall (byte-compile (lambda (x) (+ x 7))) 4) 11)
                    (error "legacy result"))
                  (poly-stats))"#,
    ).expect("legacy callback");
    let json: String = serde_json::from_str(&legacy).expect("printed JSON string");
    let stats: serde_json::Value = serde_json::from_str(&json).expect("runtime counters");
    assert_eq!(stats["elc_affine_runs"], count);
}

#[cfg(feature = "vm")]
#[test]
fn short_callbacks_can_promote_while_poly_is_enabled() {
    let mut engine = lisp::Engine::new().expect("boot");
    let promoted = engine.eval_printed(
        r#"(let* ((f (byte-compile (lambda (x) (+ (* x 3) 6))))
                  (xs (number-sequence 1 256))
                  (expected (number-sequence 9 774 3)))
             (poly-engine-mode "poly_full")
             (unless (equal (mapcar f xs) expected) (error "warmup"))
             (let* ((before (femacs-jit-status))
                    (out (mapcar f xs))
                    (after (femacs-jit-status)))
               (unless (equal out expected) (error "promoted results"))
               (or (not (plist-get before :enabled))
                   (>= (+ (- (plist-get after :hits) (plist-get before :hits))
                          (- (plist-get after :leaf-hits) (plist-get before :leaf-hits)))
                       256))))"#,
    ).expect("host promotion");
    // An explicit threshold disables the time-dependent compilation budget.
    // Without it only the two output comparisons are deterministic.
    if std::env::var("FEMACS_JIT_THRESHOLD").as_deref() == Ok("16") {
        assert_eq!(promoted, "t");
    }
}
