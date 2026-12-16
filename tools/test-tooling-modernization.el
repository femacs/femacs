;;; test-tooling-modernization.el --- Pure Elisp G4 tooling contract suite -*- lexical-binding: t; -*-

;;; Commentary:
;; Pure Elisp replacement for tools/test-tooling-modernization.py.

;;; Code:

(require 'cl-lib)
(require 'ert)
(require 'json)
(require 'std/fs)
(require 'std/json)
(require 'std/path)
(require 'std/proc)

(eval-and-compile
  (let* ((this (or load-file-name (bound-and-true-p byte-compile-current-file) buffer-file-name))
         (dir (if this (file-name-directory (expand-file-name this)) default-directory)))
    (add-to-list 'load-path dir)))

(require 'l5-sweep)
(require 'build-manuals)
(require 'android-device)
(require 'android-readiness)

(defconst test-tm--repo
  (directory-file-name
   (file-name-directory
    (directory-file-name
     (file-name-directory (file-truename (or load-file-name buffer-file-name)))))))

(defconst test-tm--elisp-bin
  (or (getenv "FEMACS_ELISP")
      (let ((cand (std-path-join (list test-tm--repo "build" "local-elisp" "elisp"))))
        (and (file-executable-p cand) cand))
      (executable-find "elisp")
      "elisp"))

(ert-deftest test-tm-l5-sweep-contracts ()
  "T16/T20: L5 heading parse, chunk ranges, fresh output guard, and stress argv."
  (should (equal (l5-sweep-parse-file-list "enumerated 2 file(s)\nlisp/a-tests.el\nlisp/b-tests.el\n")
                 '("lisp/a-tests.el" "lisp/b-tests.el")))
  (should (equal (l5-sweep-parse-file-list "lisp/a-tests.el\nlisp/b-tests.el\n")
                 '("lisp/a-tests.el" "lisp/b-tests.el")))
  (should-error (l5-sweep-parse-file-list "enumerated 3 file(s)\nlisp/a-tests.el\n"))
  (dolist (bad '("" "enumerated 0 file(s)\n" "lisp/a.el\nlisp/a.el\n" "../lisp/a.el\n" "/tmp/a.el\n" "\n"))
    (should-error (l5-sweep-parse-file-list bad)))
  (should (equal (l5-sweep-chunk-ranges 5 0 2) '((0 . 2) (2 . 4) (4 . 5))))
  (should (null (l5-sweep-chunk-ranges 0 0 3)))
  (should-error (l5-sweep-chunk-ranges 5 0 0))
  (should-error (l5-sweep-chunk-ranges 5 -1 2)))

(ert-deftest test-tm-zig-bridge-contracts ()
  "T21/T22: Pure Elisp zig-linux-linker argv filtering and missing-zig failure."
  (let ((zig-el (std-path-join (list test-tm--repo "tools" "zig-linux-linker.el"))))
    (should (file-regular-p zig-el))
    (let ((src (std-fs-read-string zig-el)))
      (should (not (string-search "/opt/homebrew" src)))
      (should (string-search "executable-find" src)))
    (let* ((tmp (make-temp-file "tm-zig-" t))
           (empty (std-path-join (list tmp "empty-bin"))))
      (unwind-protect
          (progn
            (make-directory empty t)
            (let ((env-ht (make-hash-table :test 'equal)))
              (puthash "PATH" empty env-ht)
              (puthash "ZIG" "" env-ht)
              (let ((res (std-proc-run test-tm--elisp-bin
                                       (list "--batch" "-Q" "--script" zig-el "--" "x")
                                       (list (cons "env" env-ht)))))
                (should (/= (gethash "code" res) 0)))))
        (delete-directory tmp t)))))

(ert-deftest test-tm-manual-contracts ()
  "T36/T39: 68 manuals manifest matches build-manuals-discover and tracked inputs."
  (let* ((mjson (std-path-join (list test-tm--repo "build-support" "manuals.json")))
         (data (std-json-parse (std-fs-read-string mjson)))
         (manuals (append (gethash "manuals" data) nil))
         (names (mapcar (lambda (m) (gethash "info_name" m)) manuals)))
    (should (equal (gethash "schema" data) "femacs-manuals-v1"))
    (should (= (length names) 68))
    (should (= (length names) (length (cl-remove-duplicates names :test #'equal))))
    (dolist (req '("emacs" "elisp" "org" "modus-themes"))
      (should (member req names)))
    (should (not (member "lay-flat" names)))
    (dolist (m manuals)
      (should (file-regular-p (std-path-join (list test-tm--repo (gethash "source" m))))))
    (let* ((manifest (build-manuals--read-manifest test-tm--repo))
           (disc (build-manuals--discover test-tm--repo manifest)))
      (should (= (length disc) 68)))))

(ert-deftest test-tm-android-device-and-readiness-contracts ()
  "T31/T35: Android device plan/validation and readiness receipt gates."
  (let* ((res (std-proc-run test-tm--elisp-bin
                            (list "--batch" "-Q" "--script"
                                  (std-path-join (list test-tm--repo "tools" "android-device.el"))
                                  "--" "smoke" "--plan" "--memory" "3072")))
         (plan (std-json-parse (gethash "stdout" res))))
    (should (eql (gethash "code" res) 0))
    (should (null (gethash "executed" plan :missing)))
    (should (eql (gethash "guest_memory_mib" plan) 3072)))
  (let ((r1 (std-proc-run test-tm--elisp-bin
                          (list "--batch" "-Q" "--script"
                                (std-path-join (list test-tm--repo "tools" "android-device.el"))
                                "--" "smoke" "--dump-only"))))
    (should (eql (gethash "code" r1) 2)))
  (let ((r2 (std-proc-run test-tm--elisp-bin
                          (list "--batch" "-Q" "--script"
                                (std-path-join (list test-tm--repo "tools" "android-device.el"))
                                "--" "inspect"))))
    (should (/= (gethash "code" r2) 0)))
  (let ((src (std-fs-read-string (std-path-join (list test-tm--repo "tools" "android-device.el")))))
    (should (string-search "std-proc-run" src))
    (should (string-search "\"-s\"" src))
    (should (not (string-search "shell-command" src)))
    (should (not (string-search "kill-server" src)))
    (should (not (string-search "rm -f /data/tombstones" src))))
  (let* ((tmp (make-temp-file "tm-ready-" t))
         (apk (std-path-join (list tmp "emacs.apk")))
         (so (std-path-join (list tmp "emacs.so")))
         (rec (std-path-join (list tmp "missing.json"))))
    (unwind-protect
        (progn
          (std-fs-write-string apk "apk" nil)
          (std-fs-write-string so "so" nil)
          (should (/= (android-readiness-check rec apk so t test-tm--repo) 0)))
      (delete-directory tmp t)))
  (should (not (string-search "2-typed.png"
                              (std-fs-read-string (std-path-join (list test-tm--repo "tools" "android-readiness.el")))))))

(ert-deftest test-tm-android-config-and-api-floor ()
  "T45/T48: Android config, units, API 21 floor, and modern Kotlin paths."
  (let* ((cpath (std-path-join (list test-tm--repo "build-support" "android" "arm64" "config.json")))
         (text (std-fs-read-string cpath))
         (cfg (std-json-parse text))
         (macros (gethash "macros" cfg)))
    (should (equal (gethash "schema" cfg) "femacs-android-config-v1"))
    (should (eql (gethash "api" cfg) 36))
    (should (eql (gethash "ndk_api" cfg) 21))
    (should (equal (gethash "abi" cfg) "arm64-v8a"))
    (should (equal (gethash "SYSTEM_TYPE" macros) "\"android\""))
    (dolist (bad '("/Users/" "/opt/homebrew" "/Applications/"))
      (should (not (string-search bad text)))))
  (dolist (ufile '("build-support/android/arm64/core-units.txt"
                   "build-support/android/arm64/lib-units.txt"))
    (dolist (line (split-string (std-fs-read-string (std-path-join (list test-tm--repo ufile))) "\n" t))
      (let ((tr (string-trim line)))
        (unless (string-prefix-p "#" tr)
          (should (not (string-prefix-p "/" tr)))
          (when (string-suffix-p ".c" tr)
            (let* ((rs-rel (concat (substring tr 0 -2) ".rs"))
                   (p1 (std-path-join (list test-tm--repo rs-rel)))
                   (p2 (std-path-join (list test-tm--repo "crates" "lisp-vm" "src" "ported" rs-rel))))
              (should (or (file-regular-p p1) (file-regular-p p2)))))))))
  (let ((manifest (std-fs-read-string (std-path-join (list test-tm--repo "platform" "android" "AndroidManifest.xml")))))
    (should (string-search "minSdkVersion=\"21\"" manifest))
    (should (string-search "targetSdkVersion=\"37\"" manifest))))

(ert-deftest test-tm-retention-inventory-and-zero-glue ()
  "Verify tooling-inventory.json SHA-256 + readers and zero non-external scripts."
  (let* ((ipath (std-path-join (list test-tm--repo "build-support" "tooling-inventory.json")))
         (inv (std-json-parse (std-fs-read-string ipath)))
         (entries (append (append (gethash "entries" inv) nil)
                          (append (gethash "new_entries" inv) nil)))
         (by-path (make-hash-table :test 'equal))
         (baseline-paths (make-hash-table :test 'equal)))
    (should (equal (gethash "schema" inv) "femacs-tooling-inventory-v1"))
    (should (= (length (append (gethash "entries" inv) nil)) 239))
    (dolist (e (append (gethash "entries" inv) nil))
      (puthash (gethash "path" e) t baseline-paths))
    (dolist (e entries)
      (puthash (gethash "path" e) e by-path))
    (let* ((git-res (std-proc-run "git" '("-C" "." "ls-files" "--cached" "--others" "--exclude-standard" "tools")
                                  (list (cons "cwd" test-tm--repo))))
           (listed (split-string (gethash "stdout" git-res) "\n" t)))
      (should (eql (gethash "code" git-res) 0))
      (dolist (name listed)
        (let ((abs (std-path-join (list test-tm--repo name))))
          (when (file-regular-p abs)
            (let ((entry (gethash name by-path)))
              (should entry)
              (should (equal (or (gethash "current_sha256" entry) (gethash "sha256" entry))
                             (secure-hash 'sha256 (std-fs-read-bytes abs))))
              (unless (gethash name baseline-paths)
                (should (eql (gethash "bytes" entry) (file-attribute-size (file-attributes abs))))
                (let ((readers (append (gethash "readers" entry) nil)))
                  (should readers)
                  (dolist (r readers)
                    (should (file-regular-p (std-path-join (list test-tm--repo (gethash "path" r)))))))))))))
  (dolist (p '("tools/probes/pgo-probe/nostd-main.profraw" "tools/probes/pgo-probe/nostd-exit.profraw" "tools/check-android-apk.el"))
    (if (string-suffix-p ".profraw" p)
        (should (not (file-exists-p (std-path-join (list test-tm--repo p)))))
      (let ((src (std-fs-read-string (std-path-join (list test-tm--repo p)))))
        (should (string-search "femacs-build" src))
        (should (string-search "android" src))
        (should (string-search "package" src)))))
  (let* ((ls-res (std-proc-run "git" '("ls-files") (list (cons "cwd" test-tm--repo))))
         (bad nil))
    (should (eql (gethash "code" ls-res) 0))
    (dolist (f (split-string (gethash "stdout" ls-res) "\n" t))
      (when (and (string-match-p "\\.\\(py\\|sh\\|bash\\|zsh\\|pl\\|rb\\|ps1\\|bat\\)\\'" f)
                 (not (string-match-p "\\`\\(?:editor/\\)?\\(lisp\\|test\\|etc\\|doc\\|leim\\|admin\\|emacs\\)/" f))
                 (not (member f '("docs/install.sh"
                                  "packaging/homebrew/elisp.rb"
                                  "packaging/homebrew/femacs.rb"))))
        (push f bad)))
    (should (null (nreverse bad))))))

(defun test-tooling-modernization-main (argv)
  "Run modernization contract ERT suite with --json-out and -k PATTERN."
  (let ((json-out nil)
        (pat nil)
        (args argv))
    (while args
      (let ((tok (pop args)))
        (cond
         ((equal tok "--json-out") (setq json-out (pop args)))
         ((member tok '("-k" "--pattern")) (setq pat (pop args)))
         (t (princ (format "Unknown option: %s\n" tok) #'external-debugging-output)
            (kill-emacs 2)))))
    (let* ((selector (if pat pat "^test-tm-"))
           (stats (ert-run-tests-batch selector))
           (unexpected (ert-stats-completed-unexpected stats))
           (total (ert-stats-total stats))
           (report (make-hash-table :test 'equal)))
      (puthash "passed" (if (= unexpected 0) t :false) report)
      (puthash "tests" total report)
      (when json-out
        (make-directory (file-name-directory (expand-file-name json-out)) t)
        (std-fs-write-string json-out (concat (json-serialize report) "\n") nil))
      (if (= unexpected 0) 0 1))))

(when (and noninteractive
           load-file-name
           (let ((sc (cadr (or (member "--script" command-line-args)
                               (member "-scriptload" command-line-args)))))
             (and sc (equal (file-truename sc) (file-truename load-file-name)))))
  (let* ((raw command-line-args-left)
         (args (if (equal (car raw) "--") (cdr raw) raw)))
    (setq command-line-args-left nil)
    (kill-emacs (test-tooling-modernization-main args))))

(provide 'test-tooling-modernization)
;;; test-tooling-modernization.el ends here
