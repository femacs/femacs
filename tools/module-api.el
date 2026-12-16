;;; module-api.el --- Render versioned public module ABI header -*- lexical-binding: t; -*-

;;; Commentary:
;; Pure Elisp replacement for tools/module_api.py.

;;; Code:

(require 'cl-lib)
(require 'std/fs)
(require 'std/json)
(require 'std/path)

(defun module-api-render (root)
  "Render build/generation/module-api/emacs-module.h under ROOT."
  (let* ((abs-root (file-truename (expand-file-name root)))
         (inputs (std-path-join (list abs-root "build-support" "module-api")))
         (manifest (std-json-parse (std-fs-read-string (std-path-join (list inputs "sources.json"))))))
    (unless (equal (gethash "schema" manifest) "femacs-module-api-inputs-v1")
      (error "Unknown public module API input schema"))
    (let* ((src-path (std-path-join (list abs-root "crates" "lisp-vm" "src" "ported" "src" "emacs.rs")))
           (src-text (std-fs-read-string src-path))
           (api-major (gethash "api_major" manifest))
           (case-fold-search nil))
      (unless (and (string-match "PACKAGE_VERSION:[ \t\n]*&CStr[ \t\n]*=[ \t\n]*c\"\\([0-9]+\\)\\.[^\"]+\"" src-text)
                   (= (string-to-number (match-string 1 src-text)) api-major))
        (error "Owned version requires an explicitly updated module ABI"))
      (let* ((names (cons "emacs-module.in.h"
                          (cl-loop for n from 25 to api-major
                                   collect (format "module-env-%d.h" n))))
             (files-map (gethash "files" manifest))
             (expected-keys (let (ks)
                              (maphash (lambda (k _v) (push k ks)) files-map)
                              (sort ks #'string<)))
             (sorted-names (sort (copy-sequence names) #'string<))
             (contents (make-hash-table :test 'equal)))
        (unless (equal expected-keys sorted-names)
          (error "Missing or unexpected versioned module API inputs"))
        (dolist (name names)
          (let* ((p (std-path-join (list inputs name)))
                 (attrs (file-attributes p)))
            (when (or (file-symlink-p p) (not (file-regular-p p)) (> (or (nth 7 attrs) 0) (* 1024 1024)))
              (error "Unsafe public module API input: %s" name))
            (let* ((raw (std-fs-read-bytes p))
                   (ident (gethash name files-map)))
              (unless (and (= (length raw) (gethash "bytes" ident))
                           (equal (secure-hash 'sha256 raw) (gethash "sha256" ident)))
                (error "Public module API input identity changed: %s" name))
              (puthash name (std-fs-read-string p) contents))))
        (let ((result (replace-regexp-in-string
                       "@emacs_major_version@"
                       (number-to-string api-major)
                       (gethash "emacs-module.in.h" contents)
                       t t)))
          (cl-loop for n from 25 to api-major do
                   (setq result (replace-regexp-in-string
                                 (format "@module_env_snippet_%d@" n)
                                 (gethash (format "module-env-%d.h" n) contents)
                                 result t t)))
          (when (string-match-p "@[A-Za-z_][A-Za-z_0-9]*@" result)
            (error "Unresolved public module API placeholder"))
          (let* ((dest (std-path-join (list abs-root "build" "generation" "module-api" "emacs-module.h")))
                 (gen-dir (std-path-join (list abs-root "build" "generation")))
                 (build-dir (std-path-join (list abs-root "build")))
                 (parent (file-name-directory dest)))
            (dolist (p (list build-dir gen-dir (directory-file-name parent)))
              (when (file-symlink-p p)
                (error "Module ABI output may not follow symlinks: %s" p))
              (std-fs-mkdir-p p))
            (when (file-symlink-p dest)
              (error "Module ABI destination may not be a symlink"))
            (let ((tmp (std-path-join (list (directory-file-name parent)
                                            (format ".module-api-%d.tmp" (emacs-pid))))))
              (unwind-protect
                  (progn
                    (std-fs-write-string tmp result t)
                    (set-file-modes tmp #o644)
                    (std-fs-rename tmp dest))
                (when (file-exists-p tmp)
                  (delete-file tmp))))
            dest))))))

(provide 'module-api)
;;; module-api.el ends here
