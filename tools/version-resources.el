;;; version-resources.el --- Render owned version stamps -*- lexical-binding: t; -*-

;;; Commentary:
;; Pure Elisp replacement for tools/version_resources.py.

;;; Code:

(require 'std/fs)
(require 'std/path)

(defun version-resources-render (root)
  "Render emacsver.texi and emacsver.tex into an explicit staging ROOT."
  (let* ((abs-root (expand-file-name root))
         (src-path (std-path-join (list abs-root "crates" "lisp-vm" "src" "ported" "src" "emacs.rs")))
         (source (std-fs-read-string src-path))
         (case-fold-search nil))
    (unless (string-match "PACKAGE_VERSION:[ \t\n]*&CStr[ \t\n]*=[ \t\n]*c\"\\([^\"]+\\)\"" source)
      (error "Owned source has no PACKAGE_VERSION in %s" src-path))
    (let* ((version (match-string 1 source))
           (major (car (split-string version "\\."))))
      (dolist (spec (list (list "editor/doc/emacs/emacsver.texi.in" "editor/doc/emacs/emacsver.texi" "@version@" version)
                          (list "editor/etc/refcards/emacsver.tex.in" "editor/etc/refcards/emacsver.tex" "@majorversion@" major)))
        (let* ((tmpl (std-path-join (list abs-root (nth 0 spec))))
               (dest (std-path-join (list abs-root (nth 1 spec))))
               (tok (nth 2 spec))
               (val (nth 3 spec))
               (content (replace-regexp-in-string (regexp-quote tok) val (std-fs-read-string tmpl) t t)))
          (std-fs-write-string dest content t))))))

(provide 'version-resources)
;;; version-resources.el ends here
