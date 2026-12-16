;;; test-repository-bootstrap.el --- Standalone repository bootstrap acceptance -*- lexical-binding: t; -*-

;;; Commentary:
;; Pure FEmacs `elisp' replacement for `tools/test-repository-bootstrap.py'.
;; Verifies repository layout, unignored raw inputs, ignore rules separating
;; generated artifacts from raw sources, owned build descriptions, and launcher
;; option compatibility. Supports `--before PATH', `--export DIR', and `--self-test'.

;;; Code:

(require 'cl-lib)
(require 'json)

(defun fe-boot--repo-root ()
  "Resolve repository root cleanly."
  (let* ((this-file (or load-file-name
                        (and (boundp 'byte-compile-current-file)
                             byte-compile-current-file)
                        (expand-file-name "tools/test-repository-bootstrap.el"
                                          default-directory)))
         (tools-dir (directory-file-name (file-name-directory this-file)))
         (parent (directory-file-name (file-name-directory tools-dir))))
    (if (file-exists-p (expand-file-name "Cargo.toml" parent))
        parent
      (directory-file-name (expand-file-name default-directory)))))

(defun fe-boot--find-elisp ()
  "Resolve `elisp' executable from `FEMACS_ELISP' env or `PATH'."
  (let ((env (getenv "FEMACS_ELISP")))
    (if (and env (not (string-empty-p env)))
        env
      (or (executable-find "elisp") "elisp"))))

(defun fe-boot--read-file-string (path)
  "Read UTF-8 text from PATH."
  (with-temp-buffer
    (insert-file-contents path)
    (buffer-string)))

(defun fe-boot--read-file-sha256 (path)
  "Compute lowercase hex SHA-256 of raw file bytes at PATH."
  (with-temp-buffer
    (set-buffer-multibyte nil)
    (insert-file-contents-literally path)
    (secure-hash 'sha256 (current-buffer))))

(defun fe-boot--git-check-ignore (repo relpath)
  "Run `git check-ignore --no-index -q RELPATH' in REPO and return exit status."
  (let ((default-directory (file-name-as-directory repo)))
    (call-process "git" nil nil nil "check-ignore" "--no-index" "-q" relpath)))

(defun fe-boot--case (name fn)
  "Run case NAME via FN and emit JSON progress line."
  (let* ((t0 (float-time))
         (_ (funcall fn))
         (elapsed (- (float-time) t0))
         (json-line (json-serialize `((case . ,name)
                                      (seconds . ,elapsed)
                                      (status . "passed")))))
    (princ json-line)
    (princ "\n")))

(defun fe-boot--check-layout (repo)
  "Verify standalone root layout and unignored raw inputs in REPO."
  (when (file-exists-p (expand-file-name "femacs" repo))
    (error "old implementation root remains"))
  (dolist (p '("Cargo.toml"
               "rust-toolchain.toml"
               "crates/femacs-render-abi/Cargo.toml"
               "crates/lisp-vm/src/ported/src/emacs.rs"
               "platform/macos/Core/MacTermRuntime.swift"
               "platform/macos/Metal/Metal4Renderer.swift"
               "crates/femacs-build/src/main.rs"
               "editor/lisp/ldefs-boot.el"
               "editor/admin/unidata/UnicodeData.txt"
               "editor/admin/grammars/c.by"
               "editor/leim/MISC-DIC/pinyin.map"))
    (let ((full (expand-file-name p repo)))
      (unless (file-regular-p full)
        (error "missing required source/input: %s" p))
      (unless (eql (fe-boot--git-check-ignore repo p) 1)
        (error "source ignored: %s" p)))))

(defun fe-boot--check-ignore-rules (repo)
  "Verify root `.gitignore' distinguishes generated artifacts from raw inputs."
  (dolist (name '("editor/lisp/loaddefs.el"
                  "editor/lisp/theme-loaddefs.el"
                  "editor/lisp/sample.elc"
                  "editor/etc/charsets/8859-2.map"
                  "target/temporary-file"
                  "dist/lisp/manifest.json"
                  "dist/lisp/bin/http-host"))
    (unless (eql (fe-boot--git-check-ignore repo name) 0)
      (error "generated output exposed: %s" name)))
  (dolist (name '("editor/test/data/bootstrap.xml"
                  "editor/etc/images/source.svg"
                  "editor/etc/icons/source.svg"))
    (unless (eql (fe-boot--git-check-ignore repo name) 1)
      (error "source/fixture broadly ignored: %s" name))))

(defun fe-boot--check-descriptions (repo)
  "Verify owned macOS build-support descriptions and generator recipes."
  (dolist (target '("terminal" "cocoa"))
    (let ((base (expand-file-name (concat "build-support/macos/" target) repo)))
      (dolist (name '("objects.txt" "lib-objects.txt" "libraries.txt" "config.json"))
        (unless (file-regular-p (expand-file-name name base))
          (error "missing build description: %s/%s" base name)))
      (dolist (obj (split-string
                    (fe-boot--read-file-string (expand-file-name "objects.txt" base))
                    nil t))
        (let ((stem (file-name-sans-extension (file-name-nondirectory obj))))
          (unless (or (file-exists-p (expand-file-name (concat "crates/lisp-vm/src/ported/src/" stem ".rs") repo))
                      (file-exists-p (expand-file-name (concat "src/" stem ".rs") repo))
                      (file-exists-p (expand-file-name (concat "platform/macos/Core/" stem ".swift") repo)))
            (error "missing object source for %s" obj))))))
  (let* ((recipes-raw (fe-boot--read-file-string
                       (expand-file-name "build-support/generator-recipes.json" repo)))
         (recipes (json-parse-string recipes-raw :object-type 'alist :array-type 'list)))
    (unless (> (length (alist-get 'charsets recipes)) 100)
      (error "unexpectedly few charset recipes"))
    (unless (> (length (alist-get 'unicode recipes)) 10)
      (error "unexpectedly few unicode recipes"))
    (when (or (string-match-p "emacs/" recipes-raw)
              (string-match-p "\\.\\./" recipes-raw))
      (error "external recipe path in generator-recipes.json"))
    (dolist (source '("tools/bootstrap-resources.el" "crates/femacs-build/src/macos.rs"))
      (let ((txt (fe-boot--read-file-string (expand-file-name source repo))))
        (when (string-match-p "emacs/configure" txt)
          (error "external configure reference in %s" source))))))

(defun fe-boot--check-launcher-options (repo)
  "Invoke `tools/check-cli-options.el' using the current `elisp' runtime."
  (let ((elisp-bin (fe-boot--find-elisp)))
    (with-temp-buffer
      (let* ((default-directory (file-name-as-directory repo))
             (rc (call-process elisp-bin nil (current-buffer) nil
                               "--batch" "-Q" "--script"
                               (expand-file-name "tools/check-cli-options.el" repo)))
             (out (buffer-string)))
        (unless (string-empty-p out)
          (princ out))
        (unless (eql rc 0)
          (error "tools/check-cli-options.el failed (rc=%s)" rc))))))

(defun fe-boot--check-before (repo before-path)
  "Verify moved verbatim directories against BEFORE-PATH JSON."
  (let* ((raw (fe-boot--read-file-string before-path))
         (old (json-parse-string raw :object-type 'hash-table))
         (allowed '("lisp" "test" "etc" "doc" "leim" "admin")))
    (maphash
     (lambda (name digest)
       (let* ((parts (split-string name "/" t))
              (rel-parts (if (string= (car parts) "femacs")
                             (cdr parts)
                           (error "expected femacs/ prefix in %s" name)))
              (top (car rel-parts)))
         (when (member top allowed)
           (let* ((rel (concat "editor/" (mapconcat #'identity rel-parts "/")))
                  (got (fe-boot--read-file-sha256 (expand-file-name rel repo))))
             (unless (string= got digest)
               (error "byte preservation mismatch for %s" rel))))))
     old)))

(defun fe-boot--export-clean (repo dest-raw)
  "Export tracked index entries from REPO into new directory DEST-RAW."
  (let ((dest (directory-file-name (expand-file-name dest-raw repo))))
    (when (file-exists-p dest)
      (error "export destination must be new: %s" dest))
    (make-directory dest t)
    (with-temp-buffer
      (let* ((default-directory (file-name-as-directory repo))
             (prefix (file-name-as-directory dest))
             (rc (call-process "git" nil (current-buffer) nil
                               "checkout-index" "--all" "--prefix" prefix)))
        (unless (eql rc 0)
          (error "git checkout-index failed (rc=%s): %s" rc (buffer-string)))))
    (dolist (forbidden '("emacs" "build" ".femacs-cache" "target"))
      (when (file-exists-p (expand-file-name forbidden dest))
        (error "unexpected exported directory %s in %s" forbidden dest)))
    (princ (format "fresh tracked-file export: %s\n" dest))))

(defun fe-boot--self-test (repo)
  "Run isolated self-test against current repository layout and temporary export."
  (fe-boot--check-layout repo)
  (fe-boot--check-ignore-rules repo)
  (let ((tmp (make-temp-file "fe-boot-st-" t)))
    (unwind-protect
        (let ((exp (expand-file-name "clean-export" tmp))
              (standard-output #'ignore))
          (fe-boot--export-clean repo exp)
          (unless (file-regular-p (expand-file-name "Cargo.toml" exp))
            (error "self-test: Cargo.toml missing in clean export")))
      (delete-directory tmp t)))
  (princ "test-repository-bootstrap --self-test: ok (3/3)\n"))

(defun fe-boot-main (&optional argv)
  "Entrypoint for `tools/test-repository-bootstrap.el'."
  (let* ((raw-args (or argv (copy-sequence command-line-args-left)))
         (_clear (unless argv (setq command-line-args-left nil)))
         (args (if (equal (car raw-args) "--") (cdr raw-args) raw-args))
         (repo (fe-boot--repo-root))
         (before nil)
         (export-dir nil)
         (self-test nil))
    (while args
      (let ((cur (pop args)))
        (cond
         ((or (string= cur "--self-test") (string= cur "--selftest"))
          (setq self-test t))
         ((string= cur "--before")
          (setq before (or (pop args) (error "--before requires a path"))))
         ((string= cur "--export")
          (setq export-dir (or (pop args) (error "--export requires a path"))))
         ((string-prefix-p "--before=" cur)
          (setq before (substring cur (length "--before="))))
         ((string-prefix-p "--export=" cur)
          (setq export-dir (substring cur (length "--export="))))
         (t
          (error "unknown argument: %s" cur)))))
    (if self-test
        (fe-boot--self-test repo)
      (fe-boot--case "root layout and unignored raw inputs"
                     (lambda () (fe-boot--check-layout repo)))
      (fe-boot--case "root ignore rules distinguish generated output from raw inputs"
                     (lambda () (fe-boot--check-ignore-rules repo)))
      (fe-boot--case "owned build descriptions"
                     (lambda () (fe-boot--check-descriptions repo)))
      (fe-boot--case "launcher and editor option names"
                     (lambda () (fe-boot--check-launcher-options repo)))
      (when before
        (fe-boot--case "moved data byte preservation"
                       (lambda () (fe-boot--check-before repo before))))
      (when export-dir
        (fe-boot--export-clean repo export-dir)))))

(when (and noninteractive (not (bound-and-true-p fe-boot-library-only)))
  (fe-boot-main))

(provide 'test-repository-bootstrap)
;;; test-repository-bootstrap.el ends here
