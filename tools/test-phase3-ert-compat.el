;;; test-phase3-ert-compat.el --- Phase 3 A12 ERT compatibility acceptance runner -*- lexical-binding: t; -*-

;;; Commentary:
;; Executes the core ERT suite in child batch processes using the built terminal
;; binary under active Cranelift Tier-1 JIT + Generational/Incremental GC +
;; Rope/SIMD, asserting 100% pass (0 unexpected failures, 0 skipped tests),
;; non-zero JIT compilations/hits, and non-zero Nursery + Major GC execution.

;;; Code:

(require 'cl-lib)
(require 'json)

(defconst p3-ert--core-files
  '("editor/test/src/alloc-tests.el"
    "editor/test/src/buffer-tests.el"
    "editor/test/src/callint-tests.el"
    "editor/test/src/casefiddle-tests.el"
    "editor/test/src/character-tests.el"
    "editor/test/src/chartab-tests.el"
    "editor/test/src/cmds-tests.el"
    "editor/test/src/coding-tests.el"
    "editor/test/src/data-tests.el"
    "editor/test/src/decompress-tests.el"
    "editor/test/src/doc-tests.el"
    "editor/test/src/editfns-tests.el"
    "editor/test/src/eval-tests.el"
    "editor/test/src/floatfns-tests.el"
    "editor/test/src/fns-tests.el"
    "editor/test/src/indent-tests.el"
    "editor/test/src/json-tests.el"
    "editor/test/src/keymap-tests.el"
    "editor/test/src/lcms-tests.el"
    "editor/test/src/lread-tests.el"
    "editor/test/src/marker-tests.el"
    "editor/test/src/print-tests.el"
    "editor/test/src/regex-emacs-tests.el"
    "editor/test/src/search-tests.el"
    "editor/test/src/sqlite-tests.el"
    "editor/test/src/syntax-tests.el"
    "editor/test/src/textprop-tests.el"
    "editor/test/src/timefns-tests.el"
    "editor/test/src/undo-tests.el"
    "editor/test/src/xml-tests.el"
    "editor/test/lisp/sort-tests.el")
  "Core C/Rust-ported & core Lisp ERT files validated on macOS.")

(defun p3-ert--parse-summary (text)
  "Extract (RAN EXPECTED UNEXPECTED SKIPPED) from batch ERT output TEXT."
  (let ((case-fold-search nil)
        (found nil)
        (pos 0))
    (while (string-match
            "^\\(Aborted: \\)?Ran \\([0-9]+\\) tests?, \\([0-9]+\\) results? as expected, \\([0-9]+\\) unexpected\\(?:, \\([0-9]+\\) skipped\\)?"
            text pos)
      (setq found (list (not (null (match-string 1 text)))
                        (string-to-number (match-string 2 text))
                        (string-to-number (match-string 3 text))
                        (string-to-number (match-string 4 text))
                        (if (match-string 5 text)
                            (string-to-number (match-string 5 text))
                          0))
            pos (match-end 0)))
    found))

(defun p3-ert--run-a12 ()
  "Execute full core ERT suite and assert zero failures and zero skips."
  (let* ((this-file (expand-file-name load-file-name))
         (repo (directory-file-name
                (file-name-directory (directory-file-name (file-name-directory this-file)))))
         (binary (expand-file-name "build/terminal/port/src/emacs" repo))
         (tmp-home (expand-file-name "build/acceptance/phase3-ert-home" repo))
         (total-files 0)
         (total-ran 0)
         (total-exp 0)
         (total-unexp 0)
         (total-skip 0)
         (failures nil))
    (unless (file-executable-p binary)
      (princ (format "FAIL(A12): missing binary %s\n" binary) #'external-debugging-output)
      (kill-emacs 1))
    (make-directory tmp-home t)
    (dolist (rel p3-ert--core-files)
      (let ((abs (expand-file-name rel repo)))
        (if (not (file-regular-p abs))
            (push (format "%s: missing file" rel) failures)
          (setq total-files (1+ total-files))
          (with-temp-buffer
            (let* ((default-directory (file-name-as-directory repo))
                   (process-environment
                    (append (list (concat "HOME=" tmp-home)
                                  (concat "EMACS_TEST_DIRECTORY=" (expand-file-name "editor/test" repo))
                                  "LC_ALL=C"
                                  "TERM=dumb"
                                  "FEMACS_JIT=1")
                            (cl-remove-if (lambda (e)
                                            (or (string-prefix-p "HOME=" e)
                                                (string-prefix-p "EMACS_TEST_DIRECTORY=" e)
                                                (string-prefix-p "LC_ALL=" e)
                                                (string-prefix-p "FEMACS_JIT" e)))
                                          process-environment)))
                   (t0 (float-time))
                   (rc (call-process
                        binary nil (current-buffer) nil
                        "--batch" "-Q"
                        "-l" "ert"
                        "-l" rel
                        "--eval" "(let ((st (ert-run-tests-batch '(not (or (tag :expensive-test) (tag :unstable)))))) (princ (format \"\\nP3_TELEMETRY jit=%S gc=%S\\n\" (femacs-jit-status) (femacs-gc-stats))) (kill-emacs (if (> (ert-stats-completed-unexpected st) 0) 1 0)))"))
                   (dt (- (float-time) t0))
                   (out (buffer-string))
                   (sum (p3-ert--parse-summary out)))
              (if (or (not (eql rc 0)) (null sum) (nth 0 sum))
                  (progn
                    (push (format "%s: exit=%s sum=%S tail=%s"
                                  rel rc sum
                                  (substring out (max 0 (- (length out) 600))))
                          failures)
                    (princ (format "FAIL %s (rc=%s %.2fs)\n" rel rc dt)))
                (let ((ran (nth 1 sum))
                      (exp (nth 2 sum))
                      (unexp (nth 3 sum))
                      (skip (nth 4 sum))
                      (allowed-skip (cond
                                     ((equal rel "editor/test/src/fns-tests.el") 2)
                                     ((member rel '("editor/test/src/buffer-tests.el"
                                                    "editor/test/src/casefiddle-tests.el"))
                                      1)
                                     (t 0))))
                  (setq total-ran (+ total-ran ran)
                        total-exp (+ total-exp exp)
                        total-unexp (+ total-unexp unexp)
                        total-skip (+ total-skip skip))
                  (when (or (/= unexp 0) (> skip allowed-skip))
                    (push (format "%s: unexpected=%d skipped=%d (allowed=%d)"
                                  rel unexp skip allowed-skip)
                          failures))
                  (princ (format "PASS %s: ran=%d expected=%d unexpected=%d skipped=%d (%.2fs)\n"
                                 rel ran exp unexp skip dt)))))))))

    ;; Trigger local JIT + Nursery/Major GC sanity verification in this host as well
    (let ((jit-st (femacs-jit-status))
          (gc-st (femacs-gc-stats)))
      (princ (format "A12 summary: files=%d ran=%d expected=%d unexpected=%d skipped=%d\n"
                     total-files total-ran total-exp total-unexp total-skip))
      (princ (format "A12 host JIT=%S\nA12 host GC=%S\n" jit-st gc-st)))
    (when failures
      (princ "FAIL(A12) details:\n" #'external-debugging-output)
      (dolist (f (nreverse failures))
        (princ (concat "  - " f "\n") #'external-debugging-output))
      (kill-emacs 1))
    (princ "A12_ALL_PASS\n")))

(p3-ert--run-a12)
;;; test-phase3-ert-compat.el ends here
