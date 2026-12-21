;;; bench-polyglot-p0.el --- Polyglot VM benchmark runner emitting JSON summary -*- lexical-binding: t; -*-

;;; Commentary:
;; Pure-Elisp benchmark driver exercising `poly-*' subrs when available and
;; recording wall-clock durations in milliseconds for tier comparison.

;;; Code:

(require 'json)

(declare-function poly-engine-mode "subr" (&optional mode))
(declare-function poly-eval-js "subr" (source))
(declare-function poly-stats "subr" ())
(declare-function poly-pvec-new "subr" (&rest args))
(declare-function poly-pvec-push "subr" (pvec val))

(defun femacs-bench--now-ms ()
  "Return monotonic-style wall timestamp in milliseconds."
  (* 1000.0 (float-time)))

(defun femacs-bench--measure-loop (iterations fn)
  "Run FN ITERATIONS times and return elapsed milliseconds."
  (let ((t0 (femacs-bench--now-ms))
        (i 0))
    (while (< i iterations)
      (funcall fn)
      (setq i (1+ i)))
    (- (femacs-bench--now-ms) t0)))

(defun femacs-bench-polyglot-run (&optional iterations)
  "Run polyglot micro-benchmarks (including byte-compiled Elisp hot loop) and return JSON string."
  (let* ((iters (or iterations 200))
         (has-poly (fboundp 'poly-eval-js))
         (bc-fn (byte-compile
                 (lambda (a b)
                   (+ (* a 3) (- b 1)))))
         (elc-ms (femacs-bench--measure-loop
                  iters
                  (lambda ()
                    (let ((s 0) (k 0))
                      (while (< k 50)
                        (setq s (+ s (funcall bc-fn k 7)) k (1+ k)))
                      s))))
         (elisp-ms (femacs-bench--measure-loop
                    iters
                    (lambda ()
                      (let ((s 0) (k 0))
                        (while (< k 50)
                          (setq s (+ s k) k (1+ k)))
                        s))))
         (poly-ms (if has-poly
                      (femacs-bench--measure-loop
                       iters
                       (lambda ()
                         (poly-eval-js "let a = 20; let b = 22; a + b;")))
                    0.0))
         (pvec-ms (if (fboundp 'poly-pvec-new)
                      (femacs-bench--measure-loop
                       iters
                       (lambda ()
                         (poly-pvec-push (poly-pvec-new 1 2 3) 4)))
                    0.0))
         (stats (if (fboundp 'poly-stats)
                    (poly-stats)
                  "{}")))
    (format "{\"iterations\":%d,\"has_poly\":%s,\"elc_hot_ms\":%.3f,\"elisp_loop_ms\":%.3f,\"poly_js_eval_ms\":%.3f,\"pvec_push_ms\":%.3f,\"stats\":%s}"
            iters
            (if has-poly "true" "false")
            elc-ms
            elisp-ms
            poly-ms
            pvec-ms
            stats)))

(when noninteractive
  (princ (femacs-bench-polyglot-run 200))
  (princ "\n"))

(provide 'bench-polyglot-p0)

;;; bench-polyglot-p0.el ends here
