;;; check-cli-options.el --- Check Fe launcher options against port and reference startup sources -*- lexical-binding: t; -*-

;;; Commentary:
;; Pure FEmacs `elisp' replacement for `tools/check-cli-options.py'.
;; Verifies that launcher-only flags (`-R`, `--reset-args`, `-1`, `--sequential')
;; never collide with native startup options in the Rust port, optional local
;; reference tree, or optional upstream mirror (`--upstream').

;;; Code:

(require 'cl-lib)
(require 'json)
(require 'std/http)

(defconst fe-cli-opt--upstream-repo "emacs-mirror/emacs")
(defconst fe-cli-opt--startup-files '("lisp/startup.el" "lisp/term/ns-win.el"))
(defconst fe-cli-opt--launcher-options '("-R" "--reset-args" "-1" "--sequential"))
(defconst fe-cli-opt--quoted-option-re "\"\\(--?[A-Za-z0-9][A-Za-z0-9-]*\\)\"")
(defconst fe-cli-opt--max-source-bytes 1000000)

(defun fe-cli-opt--repo-root ()
  "Resolve repository root cleanly."
  (let* ((this-file (or load-file-name
                        (and (boundp 'byte-compile-current-file)
                             byte-compile-current-file)
                        (expand-file-name "tools/check-cli-options.el"
                                          default-directory)))
         (tools-dir (directory-file-name (file-name-directory this-file)))
         (parent (directory-file-name (file-name-directory tools-dir))))
    (if (file-exists-p (expand-file-name "Cargo.toml" parent))
        parent
      (directory-file-name (expand-file-name default-directory)))))

(defun fe-cli-opt--read-file-string (path)
  "Read UTF-8 text of PATH."
  (with-temp-buffer
    (insert-file-contents path)
    (buffer-string)))

(defun fe-cli-opt--download (url)
  "Fetch UTF-8 text from URL via `std/http', bounded by max bytes."
  (let* ((resp (std-http-get url nil 10000))
         (ok (gethash "ok" resp))
         (status (gethash "status" resp))
         (body (gethash "body" resp)))
    (unless ok
      (error "HTTP GET %s returned status %s" url status))
    (unless (stringp body)
      (error "missing body from %s" url))
    (when (> (string-bytes body) fe-cli-opt--max-source-bytes)
      (error "source response too large: %s" url))
    body))

(defun fe-cli-opt--check (label files read-fn)
  "Check FILES under LABEL via READ-FN for launcher option collisions."
  (let ((conflicts nil)
        (case-fold-search nil))
    (dolist (filename files)
      (let ((source (funcall read-fn filename)))
        (when (and (or (string-prefix-p "src/" filename)
                       (string-suffix-p "/src/emacs.rs" filename))
                   (not (string-match-p "\"--help\"" source)))
          (error "startup option table missing from %s/%s" label filename))
        (when (and (or (string= filename "lisp/startup.el")
                       (string= filename "editor/lisp/startup.el"))
                   (not (string-match-p "command-switch-alist" source)))
          (error "startup code missing from %s/%s" label filename))
        (let ((line-no 1))
          (dolist (statement (split-string source "\n" nil))
            (let ((pos 0))
              (while (string-match fe-cli-opt--quoted-option-re statement pos)
                (let ((native (match-string 1 statement))
                      (next-pos (match-end 0)))
                  (dolist (launcher fe-cli-opt--launcher-options)
                    (when (or (string= native launcher)
                              (and (string-prefix-p "--" launcher)
                                   (string-prefix-p launcher native)))
                      (push (format "%s/%s:%d: %s matches %s"
                                    label filename line-no launcher native)
                            conflicts)))
                  (setq pos next-pos))))
            (setq line-no (1+ line-no))))))
    (when conflicts
      (error "%s" (mapconcat #'identity (nreverse conflicts) "\n")))
    (princ (format "%s: no launcher option conflicts\n" label))))

(defun fe-cli-opt--self-test ()
  "Run isolated unit checks for option collision and table guards."
  (let ((clean-files
         (lambda (name)
           (cond
            ((string= name "src/emacs.c") "\"--help\"\n\"--batch\"\n")
            ((string= name "lisp/startup.el") "command-switch-alist\n\"--script\"\n")
            (t "\"-nw\"\n")))))
    (let ((standard-output #'ignore))
      (fe-cli-opt--check "self-clean" '("src/emacs.c" "lisp/startup.el" "lisp/term/ns-win.el") clean-files))
    (condition-case err
        (progn
          (let ((standard-output #'ignore))
            (fe-cli-opt--check
             "self-exact"
             '("src/emacs.c")
             (lambda (_) "\"--help\"\n\"-R\"\n")))
          (error "expected exact conflict to fail"))
      (error
       (unless (string-match-p "-R matches -R" (error-message-string err))
         (error "unexpected exact conflict message: %S" err))))
    (condition-case err
        (progn
          (let ((standard-output #'ignore))
            (fe-cli-opt--check
             "self-prefix"
             '("src/emacs.c")
             (lambda (_) "\"--help\"\n\"--reset-args-extra\"\n")))
          (error "expected prefix conflict to fail"))
      (error
       (unless (string-match-p "--reset-args matches --reset-args-extra" (error-message-string err))
         (error "unexpected prefix conflict message: %S" err))))
    (condition-case err
        (progn
          (let ((standard-output #'ignore))
            (fe-cli-opt--check
             "self-missing-table"
             '("crates/lisp-vm/src/ported/src/emacs.rs")
             (lambda (_) "\"--batch\"\n")))
          (error "expected missing table to fail"))
      (error
       (unless (string-match-p "startup option table missing" (error-message-string err))
         (error "unexpected missing-table message: %S" err)))))
  (princ "check-cli-options --self-test: ok (4/4)\n"))

(defun fe-cli-opt-main (&optional argv)
  "Entrypoint for `tools/check-cli-options.el'."
  (let* ((raw-args (or argv (copy-sequence command-line-args-left)))
         (_clear (unless argv (setq command-line-args-left nil)))
         (args (if (equal (car raw-args) "--") (cdr raw-args) raw-args)))
    (if (or (member "--self-test" args) (member "--selftest" args))
        (fe-cli-opt--self-test)
      (condition-case err
          (let* ((root (fe-cli-opt--repo-root))
                 (port-files (cons "crates/lisp-vm/src/ported/src/emacs.rs"
                                   (mapcar (lambda (p) (concat "editor/" p))
                                           fe-cli-opt--startup-files)))
                 (upstream-files (cons "src/emacs.c" fe-cli-opt--startup-files))
                 (reference (expand-file-name "emacs" root)))
            (fe-cli-opt--check
             "port"
             port-files
             (lambda (name) (fe-cli-opt--read-file-string (expand-file-name name root))))
            (when (file-regular-p (expand-file-name "src/emacs.c" reference))
              (fe-cli-opt--check
               "reference"
               upstream-files
               (lambda (name) (fe-cli-opt--read-file-string (expand-file-name name reference)))))
            (when (member "--upstream" args)
              (let* ((ref-json (fe-cli-opt--download
                                (format "https://api.github.com/repos/%s/git/ref/heads/master"
                                        fe-cli-opt--upstream-repo)))
                     (parsed (json-parse-string ref-json :object-type 'alist :array-type 'list))
                     (obj (alist-get 'object parsed))
                     (commit (alist-get 'sha obj)))
                (unless (and (stringp commit)
                             (string-match-p "\\`[0-9a-f]\\{40\\}\\'" commit))
                  (error "invalid upstream commit identity"))
                (let ((base (format "https://raw.githubusercontent.com/%s/%s"
                                    fe-cli-opt--upstream-repo commit)))
                  (fe-cli-opt--check
                   (format "upstream %s" commit)
                   upstream-files
                   (lambda (name)
                     (fe-cli-opt--download (format "%s/%s" base name))))))))
        (error
         (message "CLI option check failed: %s" (error-message-string err))
         (kill-emacs 1))))))

(when (and noninteractive (not (bound-and-true-p fe-cli-opt-library-only)))
  (fe-cli-opt-main))

(provide 'check-cli-options)
;;; check-cli-options.el ends here
