;;; library-corrections.el --- Generate explicit product library corrections -*- lexical-binding: t; -*-

;;; Commentary:
;; Pure Elisp replacement for tools/library_corrections.py.

;;; Code:

(require 'cl-lib)
(require 'std/fs)
(require 'std/json)
(require 'std/path)

(defconst library-corrections--recipe "tools/fixtures/library-corrections.json")
(defconst library-corrections--output "build/generation/library-corrections")
(defconst library-corrections--schema "femacs-library-correction-build-v1")
(defconst library-corrections--limit (* 1024 1024))

(defun library-corrections--require (val msg)
  "Signal an error with MSG unless VAL is non-nil."
  (unless val (error "%s" msg)))

(defun library-corrections--physical (path)
  "Resolve PATH and reject symlink traversal."
  (let* ((abs (expand-file-name path))
         (real (file-truename abs)))
    (library-corrections--require (equal real abs) "library correction path traverses a symlink")
    abs))

(defun library-corrections--relative (value)
  "Validate relative canonical path VALUE."
  (library-corrections--require (and (stringp value) (not (string-empty-p value)))
                                "library correction relative path required")
  (let ((parts (split-string value "/")))
    (library-corrections--require
     (and (not (file-name-absolute-p value))
          (not (member ".." parts))
          (not (member "." parts))
          (not (member "" parts)))
     "noncanonical library correction path"))
  value)

(defun library-corrections--read (path)
  "Read regular bounded file at PATH returning (RAW . IDENT-HASH)."
  (let* ((phys (library-corrections--physical path))
         (attrs (file-attributes phys)))
    (library-corrections--require
     (and attrs (not (file-symlink-p phys)) (file-regular-p phys)
          (<= (nth 7 attrs) library-corrections--limit))
     "bounded ordinary library correction input required")
    (let* ((raw (std-fs-read-bytes phys))
           (ident (make-hash-table :test 'equal)))
      (library-corrections--require (<= (length raw) library-corrections--limit)
                                    "bounded ordinary library correction input required")
      (puthash "bytes" (length raw) ident)
      (puthash "sha256" (secure-hash 'sha256 raw) ident)
      (cons raw ident))))

(defun library-corrections--ident-equal (a b)
  "Return non-nil if two identity maps A and B match on bytes and sha256."
  (and (hash-table-p a) (hash-table-p b)
       (equal (gethash "bytes" a) (gethash "bytes" b))
       (equal (gethash "sha256" a) (gethash "sha256" b))))

(defun library-corrections--exact-replace-once (raw before-bytes after-bytes)
  "Replace exact single occurrence of BEFORE-BYTES with AFTER-BYTES in RAW."
  (with-temp-buffer
    (set-buffer-multibyte nil)
    (insert raw)
    (goto-char (point-min))
    (let ((found 0)
          (pos nil))
      (while (search-forward before-bytes nil t)
        (setq found (1+ found))
        (setq pos (match-beginning 0)))
      (library-corrections--require (= found 1)
                                    "library correction requires one exact original source range")
      (goto-char pos)
      (delete-region pos (+ pos (length before-bytes)))
      (insert after-bytes)
      (buffer-string))))

(defun library-corrections-recipe (repo)
  "Validate recipe under REPO and return (PIN . PREPARED-LIST)."
  (let* ((phys-repo (library-corrections--physical repo))
         (doc-pair (library-corrections--read (std-path-join (list phys-repo library-corrections--recipe))))
         (pin (cdr doc-pair))
         (val (std-json-parse (decode-coding-string (car doc-pair) 'utf-8)))
         (seen (make-hash-table :test 'equal))
         (prepared nil))
    (library-corrections--require
     (and (file-directory-p phys-repo)
          (not (equal (file-name-nondirectory phys-repo) "emacs"))
          (equal (gethash "schema" val) "femacs-library-corrections-v1")
          (listp (gethash "corrections" val))
          (<= (length (gethash "corrections" val)) 8))
     "invalid bounded library correction recipe")
    (dolist (row (gethash "corrections" val))
      (let* ((id (gethash "id" row))
             (contract (gethash "contract" row))
             (feature (gethash "feature" row))
             (source (library-corrections--relative (gethash "source" row)))
             (dest (library-corrections--relative (gethash "destination" row)))
             (pins (gethash "source_inputs" row))
             (original nil))
        (library-corrections--require
         (and (stringp contract) (not (string-blank-p contract))
              (stringp feature) (string-match-p "\\`[A-Za-z_][A-Za-z0-9_-]*\\'" feature)
              (not (gethash id seen)))
         "invalid or duplicate library correction")
        (puthash id t seen)
        (library-corrections--require
         (and (string-prefix-p "lisp/" source)
              (string-suffix-p ".el" source)
              (string-suffix-p ".el" dest)
              (equal (substring source 5) dest))
         "correction must preserve the original library location")
        (library-corrections--require
         (and (hash-table-p pins) (gethash source pins)
              (>= (hash-table-count pins) 1) (<= (hash-table-count pins) 16))
         "library correction source and related inputs required")
        (maphash
         (lambda (name expected)
           (library-corrections--relative name)
           (library-corrections--require (string-prefix-p "lisp/" name)
                                         "library source pin escaped original library tree")
           (let* ((read-res (library-corrections--read (std-path-join (list phys-repo "editor" name)))))
             (library-corrections--require
              (library-corrections--ident-equal (cdr read-res) expected)
              (format "upstream library changed; revalidate correct behavior and retire or revise correction: %s" name))
             (when (equal name source)
               (setq original (car read-res)))))
         pins)
        (let* ((before-s (gethash "before" row))
               (after-s (gethash "after" row))
               (before-b (encode-coding-string before-s 'utf-8))
               (after-b (encode-coding-string after-s 'utf-8))
               (generated nil))
          (library-corrections--require
           (and (stringp before-s) (not (string-empty-p before-s))
                (stringp after-s) (not (equal after-s before-s)))
           "library correction requires non-empty changed before/after strings")
          (setq generated (library-corrections--exact-replace-once original before-b after-b))
          (library-corrections--require
           (equal (secure-hash 'sha256 generated) (gethash "generated_sha256" row))
           "generated library differs from reviewed correction")
          (push (cons row generated) prepared))))
    (cons pin (nreverse prepared))))

(defun library-corrections--write-atomic (path raw &optional mode)
  "Write RAW bytes atomically to PATH with MODE (default #o644)."
  (let* ((phys (library-corrections--physical path))
         (parent (directory-file-name (file-name-directory phys)))
         (tmp (std-path-join (list parent (format ".correction-%d-%s" (emacs-pid) (file-name-nondirectory phys))))))
    (std-fs-mkdir-p parent)
    (unwind-protect
        (progn
          (std-fs-write-bytes tmp raw t)
          (set-file-modes tmp (or mode #o644))
          (std-fs-rename tmp phys))
      (when (file-exists-p tmp) (delete-file tmp)))))

(defun library-corrections--write-json (path obj)
  "Write OBJ as JSON atomically to PATH."
  (library-corrections--write-atomic
   path
   (encode-coding-string (concat (json-serialize obj) "\n") 'utf-8)))

(defun library-corrections-generate (repo)
  "Generate corrected Lisp sources into build/generation/library-corrections."
  (let* ((phys-repo (library-corrections--physical repo))
         (rec (library-corrections-recipe phys-repo))
         (pin (car rec))
         (prepared (cdr rec))
         (root (library-corrections--physical (std-path-join (list phys-repo library-corrections--output))))
         (lisp-out (std-path-join (list root "lisp")))
         (rows nil)
         (outputs nil))
    (std-fs-mkdir-p lisp-out)
    (dolist (pair prepared)
      (let* ((row (car pair))
             (raw (cdr pair))
             (src-path (std-path-join (list phys-repo (gethash "source" row))))
             (target (std-path-join (list lisp-out (library-corrections--relative (gethash "destination" row)))))
             (elc (concat (file-name-sans-extension target) ".elc"))
             (src-mode (logand (or (file-modes src-path) #o644) #o777))
             (entry (make-hash-table :test 'equal)))
        (library-corrections--write-atomic target raw src-mode)
        (when (file-exists-p elc) (delete-file elc))
        (puthash "id" (gethash "id" row) entry)
        (puthash "contract" (gethash "contract" row) entry)
        (puthash "source" (gethash "source" row) entry)
        (puthash "destination" (gethash "destination" row) entry)
        (puthash "feature" (gethash "feature" row) entry)
        (puthash "source_inputs" (gethash "source_inputs" row) entry)
        (puthash "generated" (cdr (library-corrections--read target)) entry)
        (puthash "bytecode" :null entry)
        (push entry rows)
        (push target outputs)))
    (let ((res (make-hash-table :test 'equal)))
      (puthash "schema" library-corrections--schema res)
      (puthash "recipe" pin res)
      (puthash "corrections" (vconcat (nreverse rows)) res)
      (puthash "original_inputs_modified" :false res)
      (puthash "behavior_accepted" :false res)
      (library-corrections--write-json (std-path-join (list root "receipt.json")) res))
    (nreverse outputs)))

(defun library-corrections-seal (repo)
  "Record compiled .elc hashes in receipt.json under REPO."
  (let* ((phys-repo (library-corrections--physical repo))
         (rec (library-corrections-recipe phys-repo))
         (pin (car rec))
         (prepared (cdr rec))
         (root (library-corrections--physical (std-path-join (list phys-repo library-corrections--output))))
         (receipt-path (std-path-join (list root "receipt.json")))
         (val (json-parse-string (std-fs-read-string receipt-path)
                                 :object-type 'hash-table :array-type 'array
                                 :null-object :null :false-object :false))
         (corrs (append (gethash "corrections" val) nil)))
    (library-corrections--require
     (and (equal (gethash "schema" val) library-corrections--schema)
          (library-corrections--ident-equal (gethash "recipe" val) pin)
          (= (length corrs) (length prepared)))
     "generated library receipt does not match current recipe")
    (cl-loop for actual in corrs
             for pair in prepared do
             (let* ((row (car pair))
                    (raw (cdr pair))
                    (target (std-path-join (list root "lisp" (gethash "destination" row))))
                    (rd (library-corrections--read target))
                    (bc (library-corrections--read (concat (file-name-sans-extension target) ".elc"))))
               (library-corrections--require
                (and (equal (gethash "id" actual) (gethash "id" row))
                     (equal (car rd) raw)
                     (library-corrections--ident-equal (gethash "generated" actual) (cdr rd))
                     (> (length (car bc)) 0))
                "generated library changed before compilation seal")
               (puthash "bytecode" (cdr bc) actual)))
    (library-corrections--write-json receipt-path val)
    val))

(defun library-corrections-install (lisp-root &optional repo)
  "Install sealed library corrections into owned LISP-ROOT."
  (let* ((phys-repo (library-corrections--physical (or repo default-directory)))
         (phys-lisp (library-corrections--physical lisp-root))
         (rec (library-corrections-recipe phys-repo))
         (pin (car rec))
         (prepared (cdr rec))
         (root (library-corrections--physical (std-path-join (list phys-repo library-corrections--output))))
         (val (json-parse-string (std-fs-read-string (std-path-join (list root "receipt.json")))
                                 :object-type 'hash-table :array-type 'array
                                 :null-object :null :false-object :false))
         (corrs (append (gethash "corrections" val) nil)))
    (library-corrections--require
     (and (file-directory-p phys-lisp)
          (or (file-in-directory-p phys-lisp (std-path-join (list phys-repo "build")))
              (file-in-directory-p phys-lisp (std-path-join (list phys-repo "dist")))))
     "library corrections install only into owned product resources")
    (library-corrections--require
     (and (equal (gethash "schema" val) library-corrections--schema)
          (library-corrections--ident-equal (gethash "recipe" val) pin)
          (= (length corrs) (length prepared)))
     "missing sealed library correction build")
    (cl-loop for actual in corrs
             for pair in prepared do
             (let* ((row (car pair))
                    (raw (cdr pair))
                    (dest-rel (library-corrections--relative (gethash "destination" row)))
                    (src-el (std-path-join (list root "lisp" dest-rel)))
                    (dst-el (std-path-join (list phys-lisp dest-rel)))
                    (src-elc (concat (file-name-sans-extension src-el) ".elc"))
                    (dst-elc (concat (file-name-sans-extension dst-el) ".elc"))
                    (rd-src (library-corrections--read src-el))
                    (rd-elc (library-corrections--read src-elc))
                    (rd-dst (library-corrections--read dst-el)))
               (library-corrections--require
                (and (equal (gethash "id" actual) (gethash "id" row))
                     (equal (car rd-src) raw)
                     (library-corrections--ident-equal (cdr rd-src) (gethash "generated" actual))
                     (library-corrections--ident-equal (cdr rd-elc) (gethash "bytecode" actual)))
                "sealed generated library or bytecode changed")
               (library-corrections--require
                (library-corrections--ident-equal (cdr rd-dst) (gethash (gethash "source" row) (gethash "source_inputs" row)))
                "product library correction requires a fresh original resource copy")
               (library-corrections--write-atomic dst-el (car rd-src) (logand (or (file-modes src-el) #o644) #o777))
               (library-corrections--write-atomic dst-elc (car rd-elc) (logand (or (file-modes src-elc) #o644) #o777))))
    (library-corrections--write-json (std-path-join (list phys-lisp ".femacs-library-corrections.json")) val)
    val))

(when (and noninteractive
           load-file-name
           (let ((sc (cadr (or (member "--script" command-line-args)
                               (member "-scriptload" command-line-args)))))
             (and sc (equal (file-truename sc) (file-truename load-file-name)))))
  (let* ((raw command-line-args-left)
         (args (if (equal (car raw) "--") (cdr raw) raw))
         (script-file (expand-file-name load-file-name))
         (repo (directory-file-name (file-name-directory (directory-file-name (file-name-directory script-file)))))
         (action nil)
         (lisp-root nil))
    (when (and args (member "--action" args))
      (setq command-line-args-left nil)
      (while args
        (let ((tok (pop args)))
          (cond
           ((equal tok "--action") (setq action (pop args)))
           ((equal tok "--lisp-root") (setq lisp-root (pop args)))
           (t (error "Unknown option for library-corrections.el: %s" tok)))))
      (unless (member action '("generate" "seal" "install"))
        (error "--action generate|seal|install required"))
      (when (and (equal action "install") (not lisp-root))
        (error "--lisp-root is required for install"))
      (cond
       ((equal action "generate") (library-corrections-generate repo))
       ((equal action "seal") (library-corrections-seal repo))
       ((equal action "install") (library-corrections-install lisp-root repo))))))

(provide 'library-corrections)
;;; library-corrections.el ends here
