;;; test-macos-stability.el --- Component contracts for local acceptance -*- lexical-binding: t; -*-

;;; Commentary:
;; Pure Elisp replacement for tools/test-macos-stability.py.

;;; Code:

(require 'cl-lib)
(require 'ert)
(require 'std/fs)
(require 'std/path)

(eval-and-compile
  (let* ((this (or load-file-name (bound-and-true-p byte-compile-current-file) buffer-file-name))
         (dir (if this (file-name-directory (expand-file-name this)) default-directory)))
    (add-to-list 'load-path dir)))

(require 'local-acceptance)
(require 'test-macos-ime)
(require 'test-macos-drag)
(require 'test-macos-delivery)

(defconst test-macos-stability--repo
  (directory-file-name
   (file-name-directory
    (directory-file-name
     (file-name-directory (file-truename (or load-file-name buffer-file-name)))))))

(ert-deftest test-macos-stability-run-check-and-fingerprints ()
  "Verify run-check failure retention, unique logs, and fingerprints."
  (let* ((base (std-path-join (list test-macos-stability--repo "build" "stability-unit")))
         (_ (make-directory base t))
         (out (make-temp-file (std-path-join (list base "s-")) t))
         (elisp-bin (local-acceptance-elisp-bin test-macos-stability--repo)))
    (unwind-protect
        (progn
          (let ((r (local-acceptance-run-check
                    test-macos-stability--repo "failed"
                    (list elisp-bin "--batch" "-Q" "--eval"
                          "(progn (princ \"diagnostic\\n\") (kill-emacs 7))")
                    out)))
            (should (eql (gethash "exit_code" r) 7))
            (should (eq (gethash "passed" r) :false))
            (should (>= (gethash "seconds" r) 0.0))
            (should (string-search "diagnostic" (std-fs-read-string (gethash "log" r)))))
          (let ((a (local-acceptance-run-check
                    test-macos-stability--repo "first"
                    (list elisp-bin "--batch" "-Q" "--eval" "(princ \"one\")") out))
                (b (local-acceptance-run-check
                    test-macos-stability--repo "second"
                    (list elisp-bin "--batch" "-Q" "--eval" "(princ \"two\")") out)))
            (should (eq (gethash "passed" a) t))
            (should (not (equal (gethash "log" a) (gethash "log" b)))))
          (let ((p (std-path-join (list out "program"))))
            (std-fs-write-string p "first" nil)
            (let ((h1 (gethash "sha256" (gethash "program" (local-acceptance-fingerprints (list (cons "program" p)))))))
              (std-fs-write-string p "second" nil)
              (let ((h2 (gethash "sha256" (gethash "program" (local-acceptance-fingerprints (list (cons "program" p)))))))
                (should (not (equal h1 h2))))))
          (should-error (local-acceptance-fingerprints (list (cons "program" (std-path-join (list out "missing")))))))
      (delete-directory out t))))

(ert-deftest test-macos-stability-ime-and-drag-contracts ()
  "Verify IME commit matching, titlebar coords, drag validators, and retired gate."
  (let ((s1 (make-hash-table :test 'equal))
        (s2 (make-hash-table :test 'equal))
        (s3 (make-hash-table :test 'equal)))
    (puthash "marked" :false s1) (puthash "text" "别的汉字" s1)
    (puthash "marked" t s2)      (puthash "text" "你好" s2)
    (puthash "marked" :false s3) (puthash "text" "你好" s3)
    (should (not (test-macos-ime-commit-matches s1 "你好")))
    (should (not (test-macos-ime-commit-matches s2 "你好")))
    (should (test-macos-ime-commit-matches s3 "你好")))
  (let* ((tmp (make-temp-file "stability-ex-" t))
         (existing (std-path-join (list tmp "existing")))
         (ev (std-path-join (list existing "evidence"))))
    (unwind-protect
        (progn
          (make-directory existing t)
          (std-fs-write-string ev "retain" nil)
          (should-error (test-macos-ime-new-output existing))
          (should (equal (std-fs-read-string ev) "retain")))
      (delete-directory tmp t)))
  (should (not (file-exists-p (std-path-join (list test-macos-stability--repo "tools" "verify-dod.sh")))))
  (should (file-regular-p (std-path-join (list test-macos-stability--repo "tools" "local-acceptance.el"))))
  (should (string-search "verify-dod.sh"
                         (std-fs-read-string (std-path-join (list test-macos-stability--repo "docs" "retired-scaffolding.md")))))
  (let* ((src (std-fs-read-string (std-path-join (list test-macos-stability--repo "crates" "lisp-vm" "src" "ported" "src" "emacs.rs"))))
         (pos 0)
         (hits 0))
    (should (not (string-search "if ! (emacs_executable.is_null () && *emacs_executable != 0)" src)))
    (while (string-search "if ! (! emacs_executable.is_null () && *emacs_executable != 0)" src pos)
      (setq hits (1+ hits)
            pos (1+ (string-search "if ! (! emacs_executable.is_null () && *emacs_executable != 0)" src pos))))
    (should (>= hits 2)))
  (let ((rec (make-hash-table :test 'equal)))
    (puthash "windowTitle" "Femacs IME B" rec)
    (puthash "windowFrame" [700.0 651.0 457.0 406.0] rec)
    (puthash "event" "windowDidBecomeKey" rec)
    (puthash "clientHasInputContext" t rec)
    (puthash "clientIsCurrentInputContext" t rec)
    (puthash "selectedKeyboardInputSource" "com.apple.keylayout.ABC" rec)
    (should (equal (test-macos-ime-titlebar-click-point (list rec) "Femacs IME B" 1117.0) '(928.5 74.0)))
    (should (null (test-macos-ime-titlebar-click-point (list rec) "Missing Frame" 1117.0)))
    (should (eq (gethash "clientIsCurrentInputContext"
                         (test-macos-ime-client-source-sample (list rec) "Femacs IME B" '("windowDidBecomeKey")))
                t)))
  (let ((ready (make-hash-table :test 'equal))
        (ready-bad (make-hash-table :test 'equal))
        (m (make-hash-table :test 'equal))
        (c1 (make-hash-table :test 'equal))
        (c2 (make-hash-table :test 'equal)))
    (puthash "pid" 42 ready) (puthash "native" "ns" ready)
    (puthash "frame" "Femacs Drag Target" ready) (puthash "opened" "hello\n" ready)
    (puthash "pid" 42 ready-bad) (puthash "native" "ns" ready-bad)
    (puthash "frame" "Femacs Drag Target" ready-bad) (puthash "opened" "wrong" ready-bad)
    (puthash "frame-live" t m) (puthash "name" "Femacs Drag Target" m)
    (puthash "x" 120 m) (puthash "y" 180 m)
    (puthash "event" "draggingUpdated" c1)
    (puthash "event" "performDragOperation" c2)
    (should (eq (car (test-macos-drag-validate-drag-receipt ready (list m) (list c1 c2) "hello\n" 42)) t))
    (should (null (car (test-macos-drag-validate-drag-receipt ready-bad (list m) (list c1 c2) "hello\n" 42))))
    (should (null (car (test-macos-drag-validate-drag-receipt ready (list m) (list c1) "hello\n" 42))))))

(ert-deftest test-macos-stability-zero-py-sh-and-support-matrix ()
  "Verify zero Python/Shell glue under tools/ and support-matrix anchors."
  (dolist (rel '("tools/verify-dod.sh" "tools/gen-lisp-mk.py" "tools/l1-worklist.sh"
                 "tools/loadup-fixture.sh" "tools/reconcile-link-ratchets.sh"
                 "tools/probes/bytecode-hot/bytecode_hot.rs"))
    (should (not (file-exists-p (std-path-join (list test-macos-stability--repo rel))))))
  (let ((tdir (std-path-join (list test-macos-stability--repo "tools"))))
    (should (null (std-fs-glob tdir "**/*.py")))
    (should (null (std-fs-glob tdir "**/*.sh")))
    (should (null (std-fs-glob tdir "*.py")))
    (should (null (std-fs-glob tdir "*.sh"))))
  (let ((matrix (std-fs-read-string (std-path-join (list test-macos-stability--repo "docs" "support-matrix.md")))))
    (dolist (retained '("Linux" "Windows" "Haiku" "Android arm64" "macOS arm64 Cocoa"))
      (should (string-search retained matrix)))))

(when (and noninteractive
           load-file-name
           (let ((sc (cadr (or (member "--script" command-line-args)
                               (member "-scriptload" command-line-args)))))
             (and sc (equal (file-truename sc) (file-truename load-file-name)))))
  (setq command-line-args-left nil)
  (let ((stats (ert-run-tests-batch "^test-macos-stability-")))
    (kill-emacs (if (= (ert-stats-completed-unexpected stats) 0) 0 1))))

(provide 'test-macos-stability)
;;; test-macos-stability.el ends here
