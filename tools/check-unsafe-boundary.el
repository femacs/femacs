#!/usr/bin/env -S elisp --script
;;; check-unsafe-boundary.el --- Audit Rust unsafe boundaries and VM/ABI invariants -*- lexical-binding: t; -*-

;;; Commentary:
;; Pure FEmacs `elisp' replacement for `tools/check-unsafe-boundary.py'.
;; Implements the static and binary verification gates for U1-U8 / AU1-AU8:
;;   * Discovers actual Cargo workspace packages and target-compiled source files.
;;   * Measures `#![forbid(unsafe_code)]', `#![allow(unsafe_op_in_unsafe_fn)]',
;;     `#![allow(static_mut_refs)]', `unsafe fn', `unsafe { ... }',
;;     `SAFETY:' documentation coverage, `static mut' items, `extern "C"',
;;     and non-generated `include!' edges.
;;   * Validates `tools/unsafe-boundary-manifest.json' contracts.
;;   * Verifies on linked binaries (`nm') that VM/pdump singleton state and
;;     required external ABI entrypoints survive link optimization.
;;
;; Streaming, file-bounded, pure Lisp stdlib.

;;; Code:

(require 'cl-lib)
(require 'json)
(require 'subr-x)

(defconst cub--generated-include-basenames
  '("config.rs"
    "globals.rs"
    "symbol-names.rs"
    "epaths.rs"
    "swift-exports.rs"
    "runtime.rs"
    "buildobj.rs"
    "macuvs.rs"
    "charprop.rs"
    "ftoastr.rs"
    "strftime.rs"))

(defconst cub--generated-include-prefixes '("uni-"))

(defconst cub--ported-trees
  '("src" "lib" "lib-src" "lwlib" "oldXMenu" "nt" "exec" "msdos"))

(defconst cub--native-crate-trees
  '("crates"))

(defconst cub--native-comp-required-exports
  '("Fcomp_el_to_eln_filename"
    "Fnative_elisp_load"
    "hash_native_abi"
    "load_comp_unit"
    "syms_of_comp"
    "wrong_type_argument"
    "push_handler"
    "record_unwind_protect_excursion"
    "slow_eq"
    "set_internal"
    "specbind"))

(defconst cub--rust-ident-syntax
  (let ((st (make-syntax-table)))
    (modify-syntax-entry ?_ "w" st)
    st)
  "Syntax table where `_' is a word constituent so `\\<'/`\\>' match Python `\\b'.")

(defconst cub--inner-allow-re
  "#![ \t\r\n]*\\[[ \t\r\n]*allow[ \t\r\n]*(\\(\\(?:.\\|\n\\)*?\\))[ \t\r\n]*\\]")
(defconst cub--forbid-unsafe-re
  "#!?[ \t\r\n]*\\[[ \t\r\n]*forbid[ \t\r\n]*([ \t\r\n]*unsafe_code[ \t\r\n]*)[ \t\r\n]*\\]")
(defconst cub--extern-block-re "\\b\\(?:unsafe[ \t\r\n]+\\)?extern[ \t\r\n]+{")
(defconst cub--static-mut-re "\\bstatic[ \t\r\n]+mut[ \t\r\n]+[A-Za-z_][A-Za-z0-9_]*")
(defconst cub--fn-sig-re
  "^[ \t]*\\(?:pub\\(?:[ \t\r\n]*([^)]*)\\)?[ \t\r\n]+\\)?\\(?:\\(?:const\\|async\\)[ \t\r\n]+\\)*\\(\\(?:unsafe[ \t\r\n]+\\)\\|\\(?:safe[ \t\r\n]+\\)\\)?\\(extern[ \t\r\n]+\\)?fn[ \t\r\n]+\\([A-Za-z_][A-Za-z0-9_]*\\)\\b")
(defconst cub--unsafe-block-re "\\bunsafe[ \t\r\n]*{")
(defconst cub--unsafe-attr-re "#[ \t\r\n]*\\[[ \t\r\n]*unsafe[ \t\r\n]*(")
(defconst cub--unsafe-impl-trait-re "\\bunsafe[ \t\r\n]+\\(?:impl\\|trait\\)\\b")
(defconst cub--safety-comment-re "\\bSAFETY[ \t\r\n]*:")

(defun cub--repo-root ()
  "Resolve repository root from script location or `default-directory'."
  (let* ((this-file (or load-file-name
                        (and (boundp 'byte-compile-current-file)
                             byte-compile-current-file)
                        (expand-file-name "tools/check-unsafe-boundary.el"
                                          default-directory)))
         (tools-dir (directory-file-name (file-name-directory (file-truename this-file))))
         (parent (directory-file-name (file-name-directory tools-dir))))
    (if (file-exists-p (expand-file-name "Cargo.toml" parent))
        parent
      (directory-file-name (file-truename default-directory)))))

(defun cub--read-text (path)
  "Read UTF-8 text of PATH cleanly (invalid bytes preserved like replace)."
  (with-temp-buffer
    (set-buffer-multibyte nil)
    (insert-file-contents-literally path)
    (decode-coding-region (point-min) (point-max) 'utf-8)
    (set-buffer-multibyte t)
    (buffer-string)))

(defun cub--write-text (path text)
  "Write UTF-8 TEXT atomically to PATH, creating parent directories."
  (let ((parent (file-name-directory path)))
    (when parent
      (make-directory parent t)))
  (let ((coding-system-for-write 'utf-8))
    (with-temp-file path
      (insert text))))

(defun cub--mask-preserving-newlines (beg end)
  "Replace non-newline characters in [BEG, END) with spaces."
  (save-excursion
    (goto-char beg)
    (let ((pos beg))
      (while (search-forward "\n" end t)
        (let ((nl (1- (point))))
          (when (> nl pos)
            (delete-region pos nl)
            (goto-char pos)
            (insert (make-string (- nl pos) ?\s))
            (forward-char 1)))
        (setq pos (point)))
      (when (> end pos)
        (delete-region pos end)
        (goto-char pos)
        (insert (make-string (- end pos) ?\s))))))

(defun cub--word-char-p (ch)
  "Return non-nil if CH is ASCII alphanumeric or underscore."
  (and ch
       (or (<= ?a ch ?z)
           (<= ?A ch ?Z)
           (<= ?0 ch ?9)
           (= ch ?_))))

(defun cub--strip-comments-and-strings (source)
  "Replace comments and string/char literals in SOURCE with spaces."
  (with-temp-buffer
    (insert source)
    (goto-char (point-min))
    (let ((case-fold-search nil))
      (while (re-search-forward "//\\|/\\*\\|[bc]r#*\"\\|r#*\"\\|b'\\|'\\|\"" nil t)
        (let ((beg (match-beginning 0))
              (tok (match-string 0)))
          (cond
           ((string= tok "//")
            (let ((eol (line-end-position)))
              (cub--mask-preserving-newlines beg eol)
              (goto-char eol)))
           ((string= tok "/*")
            (let ((depth 1))
              (while (and (> depth 0)
                          (re-search-forward "/\\*\\|\\*/" nil 'move))
                (if (string= (match-string 0) "/*")
                    (setq depth (1+ depth))
                  (setq depth (1- depth))))
              (cub--mask-preserving-newlines beg (point))))
           ((string= tok "\"")
            (let ((done nil))
              (while (and (not done) (re-search-forward "\\\\\\(?:.\\|\n\\)\\|\"" nil 'move))
                (when (string= (match-string 0) "\"")
                  (setq done t)))
              (cub--mask-preserving-newlines beg (point))))
           ((or (string-prefix-p "r" tok)
                (string-prefix-p "br" tok)
                (string-prefix-p "cr" tok))
            (if (and (string-prefix-p "r" tok)
                     (> beg (point-min))
                     (cub--word-char-p (char-before beg)))
                (goto-char (1+ beg))
              (let* ((prefix-char (aref tok 0))
                     (hash-start (+ beg (if (or (= prefix-char ?b) (= prefix-char ?c)) 2 1)))
                     (hashes (- (1- (point)) hash-start))
                     (closer (concat "\"" (make-string hashes ?#))))
                (search-forward closer nil 'move)
                (cub--mask-preserving-newlines beg (point)))))
           ((string= tok "b'")
            (let ((next (char-after (point))))
              (cond
               ((eq next ?\\)
                (let ((limit (min (line-end-position) (+ beg 9))))
                  (if (search-forward "'" limit t)
                      (cub--mask-preserving-newlines beg (point))
                    (goto-char (1+ beg)))))
               ((and next
                     (not (= next ?\n))
                     (eq (char-after (1+ (point))) ?'))
                (goto-char (+ beg 4))
                (cub--mask-preserving-newlines beg (point)))
               (t
                (goto-char (1+ beg))))))
           ((string= tok "'")
            (let ((next (char-after (point))))
              (cond
               ((eq next ?\\)
                (let ((limit (min (line-end-position) (+ beg 13))))
                  (if (search-forward "'" limit t)
                      (cub--mask-preserving-newlines beg (point))
                    (goto-char (1+ beg)))))
               ((and next
                     (not (= next ?\n))
                     (eq (char-after (1+ (point))) ?'))
                (goto-char (+ beg 3))
                (cub--mask-preserving-newlines beg (point)))
               (t
                (goto-char (1+ beg))))))))))
    (buffer-string)))

(defun cub--count-matches-in-str (re str &optional case-insensitive exclude-lifetime-quote)
  "Count non-overlapping matches of RE in STR with `cub--rust-ident-syntax'."
  (with-syntax-table cub--rust-ident-syntax
    (let ((case-fold-search case-insensitive)
          (count 0)
          (pos 0))
      (while (string-match re str pos)
        (let ((beg (match-beginning 0))
              (end (match-end 0)))
          (unless (and exclude-lifetime-quote
                       (> beg 0)
                       (= (aref str (1- beg)) ?'))
            (setq count (1+ count)))
          (setq pos (max (1+ pos) end))))
      count)))

(defun cub--extract-include-targets (raw scrubbed)
  "Extract literal targets of include!(...) from SCRUBBED and RAW."
  (with-syntax-table cub--rust-ident-syntax
    (let ((case-fold-search nil)
          (targets nil)
          (pos 0))
      (while (string-match "\\binclude![ \t\r\n]*(" scrubbed pos)
        (let ((end (match-end 0)))
          (when (string-match "\\`[ \t\r\n]*\"\\([^\"]+\\)\"[ \t\r\n]*)" (substring raw end))
            (push (match-string 1 (substring raw end)) targets))
          (setq pos end)))
      (nreverse targets))))

(defun cub--extract-path-attrs (raw scrubbed)
  "Extract literal targets of `#[path = \"...\"]' from RAW/SCRUBBED."
  (let ((case-fold-search nil)
        (targets nil)
        (pos 0))
    (while (string-match "#[ \t\r\n]*\\[[ \t\r\n]*path[ \t\r\n]*=" scrubbed pos)
      (let* ((end (match-end 0))
             (tail (substring raw end)))
        (when (string-match "\\`[ \t\r\n]*\"\\([^\"]+\\)\"[ \t\r\n]*\\]" tail)
          (push (match-string 1 tail) targets))
        (setq pos end)))
    (nreverse targets)))

(defun cub--generated-data-include-p (target)
  "Return non-nil if include TARGET refers to a generated data table."
  (let ((base (file-name-nondirectory target)))
    (or (member base cub--generated-include-basenames)
        (cl-some (lambda (prefix) (string-prefix-p prefix base))
                 cub--generated-include-prefixes))))

(defun cub--fn-definition-p (scrubbed match-end)
  "Distinguish `fn foo(...) { ... }' definitions from foreign `fn foo(...);' decls."
  (let ((n (length scrubbed))
        (i match-end)
        (paren-depth 0)
        (started-params nil)
        (angle-depth 0)
        (result nil)
        (done nil))
    (while (and (< i n) (not done))
      (let ((ch (aref scrubbed i)))
        (cond
         ((= ch ?\()
          (setq paren-depth (1+ paren-depth))
          (setq started-params t))
         ((= ch ?\))
          (setq paren-depth (1- paren-depth))
          (when (and started-params (<= paren-depth 0))
            (setq i (1+ i))
            (setq done t)))))
      (unless done
        (setq i (1+ i))))
    (setq done nil)
    (while (and (< i n) (not done))
      (let ((ch (aref scrubbed i)))
        (cond
         ((= ch ?<)
          (setq angle-depth (1+ angle-depth)))
         ((and (= ch ?>) (or (= i 0) (/= (aref scrubbed (1- i)) ?-)))
          (when (> angle-depth 0)
            (setq angle-depth (1- angle-depth))))
         ((= angle-depth 0)
          (cond
           ((= ch ?{)
            (setq result t)
            (setq done t))
           ((= ch ?\;)
            (setq result nil)
            (setq done t))))))
      (setq i (1+ i)))
    result))

(defun cub--split-lines-python (raw)
  "Split RAW like Python `split(\"\\n\")' popping one trailing empty string."
  (let ((lines (split-string raw "\n" nil)))
    (when (and lines (string= (car (last lines)) ""))
      (setq lines (butlast lines)))
    lines))

(defun cub--count-newlines-in-range (str beg end)
  "Count `\\n' chars in STR between BEG (inclusive) and END (exclusive)."
  (let ((count 0)
        (i beg))
    (while (< i end)
      (when (= (aref str i) ?\n)
        (setq count (1+ count)))
      (setq i (1+ i)))
    count))

(defun cub--analyze-rust-file (path rel)
  "Analyze Rust source PATH at repo-relative POSIX REL, returning alist metrics."
  (let* ((raw (cub--read-text path))
         (scrubbed (cub--strip-comments-and-strings raw))
         (lines-list (cub--split-lines-python raw))
         (lines-vec (vconcat lines-list))
         (num-lines (length lines-vec))
         (allow-tokens (make-hash-table :test 'equal))
         (forbid-unsafe nil)
         (fn-defs 0)
         (unsafe-fn-defs 0)
         (extern-c-fn-defs 0)
         (unsafe-blocks 0)
         (safety-documented-blocks 0)
         (case-fold-search nil))
    (with-syntax-table cub--rust-ident-syntax
      (let ((pos 0))
        (while (string-match cub--inner-allow-re scrubbed pos)
          (dolist (tok (split-string (match-string 1 scrubbed) "," t "[ \t\r\n]+"))
            (puthash tok t allow-tokens))
          (setq pos (max (1+ pos) (match-end 0)))))
      (setq forbid-unsafe (not (null (string-match-p cub--forbid-unsafe-re scrubbed))))
      (let ((pos 0))
        (while (string-match cub--fn-sig-re scrubbed pos)
          (let ((m-end (match-end 0))
                (has-unsafe (match-string 1 scrubbed))
                (has-extern (match-string 2 scrubbed)))
            (when (cub--fn-definition-p scrubbed m-end)
              (setq fn-defs (1+ fn-defs))
              (when (and has-unsafe (string-prefix-p "unsafe" has-unsafe))
                (setq unsafe-fn-defs (1+ unsafe-fn-defs)))
              (when has-extern
                (setq extern-c-fn-defs (1+ extern-c-fn-defs))))
            (setq pos (max (1+ pos) m-end)))))
      (let ((pos 0)
            (newline-cache-idx 0)
            (newline-cache-lines 0))
        (while (string-match cub--unsafe-block-re scrubbed pos)
          (let ((m-start (match-beginning 0))
                (m-end (match-end 0)))
            (setq unsafe-blocks (1+ unsafe-blocks))
            (setq newline-cache-lines
                  (+ newline-cache-lines
                     (cub--count-newlines-in-range scrubbed newline-cache-idx m-start)))
            (setq newline-cache-idx m-start)
            (let* ((line-idx newline-cache-lines)
                   (win-start (max 0 (- line-idx 5)))
                   (win-end (min num-lines (+ line-idx 4)))
                   (win-lines nil)
                   (k win-start))
              (while (< k win-end)
                (push (aref lines-vec k) win-lines)
                (setq k (1+ k)))
              (let ((window-text (mapconcat #'identity (nreverse win-lines) "\n"))
                    (case-fold-search t))
                (when (string-match-p cub--safety-comment-re window-text)
                  (setq safety-documented-blocks (1+ safety-documented-blocks)))))
            (setq pos (max (1+ pos) m-end)))))
      (let* ((all-includes (cub--extract-include-targets raw scrubbed))
             (stitching 0)
             (generated 0))
        (dolist (inc all-includes)
          (if (cub--generated-data-include-p inc)
              (setq generated (1+ generated))
            (setq stitching (1+ stitching))))
        `(("allow_static_mut_refs" . ,(if (gethash "static_mut_refs" allow-tokens) t :false))
          ("allow_unsafe_op_in_unsafe_fn" . ,(if (gethash "unsafe_op_in_unsafe_fn" allow-tokens) t :false))
          ("extern_c_blocks" . ,(cub--count-matches-in-str cub--extern-block-re scrubbed))
          ("extern_c_fn_defs" . ,extern-c-fn-defs)
          ("file" . ,rel)
          ("fn_defs" . ,fn-defs)
          ("forbid_unsafe_code" . ,(if forbid-unsafe t :false))
          ("generated_includes" . ,generated)
          ("lines" . ,num-lines)
          ("safety_documented_blocks" . ,safety-documented-blocks)
          ("static_mut_items" . ,(cub--count-matches-in-str cub--static-mut-re scrubbed nil t))
          ("stitching_includes" . ,stitching)
          ("unsafe_attrs" . ,(cub--count-matches-in-str cub--unsafe-attr-re scrubbed))
          ("unsafe_blocks" . ,unsafe-blocks)
          ("unsafe_fn_defs" . ,unsafe-fn-defs)
          ("unsafe_impl_traits" . ,(cub--count-matches-in-str cub--unsafe-impl-trait-re scrubbed)))))))

(defun cub--parse-workspace-members (repo)
  "Return ordered list of Cargo workspace member strings from REPO/Cargo.toml."
  (let ((cargo-toml (expand-file-name "Cargo.toml" repo)))
    (if (not (file-regular-p cargo-toml))
        nil
      (let* ((raw (cub--read-text cargo-toml))
             (text (cub--strip-comments-and-strings raw))
             (case-fold-search nil))
        (if (not (string-match "members[ \t\r\n]*=[ \t\r\n]*\\[\\(\\(?:.\\|\n\\)*?\\)\\]" text))
            nil
          (if (not (string-match "members[ \t\r\n]*=[ \t\r\n]*\\[\\(\\(?:.\\|\n\\)*?\\)\\]" raw))
              nil
            (let ((block (match-string 1 raw))
                  (pos 0)
                  (members nil))
              (while (string-match "\"\\([^\"]+\\)\"" block pos)
                (push (match-string 1 block) members)
                (setq pos (match-end 0)))
              (nreverse members))))))))

(defun cub--summarize-rows (rows)
  "Summarize a list of file-metric alists into aggregate totals."
  (let ((total 0)
        (forbid 0)
        (allow-op 0)
        (allow-mut 0)
        (fn-defs 0)
        (unsafe-fns 0)
        (extern-fns 0)
        (extern-blocks 0)
        (unsafe-blocks 0)
        (unsafe-attrs 0)
        (unsafe-impls 0)
        (safety-docs 0)
        (static-muts 0)
        (stitching 0)
        (generated 0))
    (dolist (r rows)
      (setq total (1+ total))
      (when (eq (cdr (assoc "forbid_unsafe_code" r)) t)
        (setq forbid (1+ forbid)))
      (when (eq (cdr (assoc "allow_unsafe_op_in_unsafe_fn" r)) t)
        (setq allow-op (1+ allow-op)))
      (when (eq (cdr (assoc "allow_static_mut_refs" r)) t)
        (setq allow-mut (1+ allow-mut)))
      (setq fn-defs (+ fn-defs (cdr (assoc "fn_defs" r))))
      (setq unsafe-fns (+ unsafe-fns (cdr (assoc "unsafe_fn_defs" r))))
      (setq extern-fns (+ extern-fns (cdr (assoc "extern_c_fn_defs" r))))
      (setq extern-blocks (+ extern-blocks (cdr (assoc "extern_c_blocks" r))))
      (setq unsafe-blocks (+ unsafe-blocks (cdr (assoc "unsafe_blocks" r))))
      (setq unsafe-attrs (+ unsafe-attrs (cdr (assoc "unsafe_attrs" r))))
      (setq unsafe-impls (+ unsafe-impls (cdr (assoc "unsafe_impl_traits" r))))
      (setq safety-docs (+ safety-docs (cdr (assoc "safety_documented_blocks" r))))
      (setq static-muts (+ static-muts (cdr (assoc "static_mut_items" r))))
      (setq stitching (+ stitching (cdr (assoc "stitching_includes" r))))
      (setq generated (+ generated (cdr (assoc "generated_includes" r)))))
    `(("allow_static_mut_refs_files" . ,allow-mut)
      ("allow_unsafe_op_files" . ,allow-op)
      ("extern_c_blocks" . ,extern-blocks)
      ("extern_c_fn_defs" . ,extern-fns)
      ("fn_defs" . ,fn-defs)
      ("forbid_unsafe_files" . ,forbid)
      ("generated_includes" . ,generated)
      ("safety_documented_blocks" . ,safety-docs)
      ("static_mut_items" . ,static-muts)
      ("stitching_includes" . ,stitching)
      ("total_files" . ,total)
      ("unsafe_attrs" . ,unsafe-attrs)
      ("unsafe_blocks" . ,unsafe-blocks)
      ("unsafe_fn_defs" . ,unsafe-fns)
      ("unsafe_impl_traits" . ,unsafe-impls))))

(defun cub--walk-rs-files (dir)
  "Return sorted list of `.rs' file paths under DIR, pruning `target' and `build'."
  (let ((acc nil))
    (when (file-directory-p dir)
      (let ((stack (list (directory-file-name dir))))
        (while stack
          (let ((cur (pop stack)))
            (dolist (name (directory-files cur nil nil t))
              (unless (member name '("." ".."))
                (let ((full (expand-file-name name cur)))
                  (cond
                   ((file-symlink-p full)
                    (when (and (file-regular-p full) (string-suffix-p ".rs" name))
                      (push full acc)))
                   ((file-directory-p full)
                    (unless (member name '("target" "build"))
                      (push full stack)))
                   ((and (file-regular-p full) (string-suffix-p ".rs" name))
                    (push full acc))))))))))
    (sort acc #'string<)))

(defun cub--relative-posix (path repo)
  "Return PATH relative to resolved REPO, or nil if outside."
  (let ((true-path (file-truename path))
        (true-repo (file-name-as-directory (file-truename repo))))
    (when (string-prefix-p true-repo true-path)
      (substring true-path (length true-repo)))))

(defun cub--relative-posix-raw (path repo)
  "Return non-symlink-dereferenced PATH relative to REPO."
  (let ((canon-repo (file-name-as-directory (file-truename repo))))
    (if (string-prefix-p canon-repo path)
        (substring path (length canon-repo))
      (file-relative-name path canon-repo))))

(defun cub--discover-active-product-files (repo workspace-members)
  "Return hash set of repo-relative POSIX paths mounted by Cargo workspace crates."
  (let ((active (make-hash-table :test 'equal))
        (queue nil))
    (dolist (member workspace-members)
      (let ((member-dir (expand-file-name member repo)))
        (when (file-exists-p member-dir)
          (let ((member-toml (expand-file-name "Cargo.toml" member-dir)))
            (when (file-regular-p member-toml)
              (let ((toml-raw (cub--read-text member-toml))
                    (pos 0)
                    (case-fold-search nil))
                (while (string-match "path[ \t\r\n]*=[ \t\r\n]*\"\\([^\"]+\\.rs\\)\"" toml-raw pos)
                  (let* ((cand (file-truename (expand-file-name (match-string 1 toml-raw) member-dir)))
                         (rel (and (file-regular-p cand) (cub--relative-posix cand repo))))
                    (when (and rel (not (gethash rel active)))
                      (puthash rel t active)
                      (push cand queue)))
                  (setq pos (match-end 0))))))
          (dolist (rs (cub--walk-rs-files member-dir))
            (let* ((resolved (file-truename rs))
                   (rel (cub--relative-posix resolved repo)))
              (when (and rel (not (gethash rel active)))
                (puthash rel t active)
                (push resolved queue)))))))
    (while queue
      (let* ((cur (pop queue))
             (raw (cub--read-text cur))
             (scrubbed (cub--strip-comments-and-strings raw))
             (parent (file-name-directory cur)))
        (dolist (ref (append (cub--extract-path-attrs raw scrubbed)
                             (cub--extract-include-targets raw scrubbed)))
          (let* ((cand (file-truename (expand-file-name ref parent)))
                 (rel (and (file-regular-p cand) (cub--relative-posix cand repo))))
            (when (and rel (not (gethash rel active)))
              (puthash rel t active)
              (push cand queue))))))
    active))

(defun cub--collect-repo-metrics (repo)
  "Collect Rust unsafe boundary metrics across REPO."
  (let* ((repo (directory-file-name (file-truename repo)))
         (workspace-members (cub--parse-workspace-members repo))
         (active-set (cub--discover-active-product-files repo workspace-members))
         (files-data nil)
         (seen (make-hash-table :test 'equal))
         (roots nil))
    (dolist (member workspace-members)
      (let ((p (expand-file-name member repo)))
        (when (file-exists-p p)
          (push p roots))))
    (dolist (name (append cub--ported-trees cub--native-crate-trees))
      (let ((p (expand-file-name name repo)))
        (when (file-exists-p p)
          (push p roots))))
    (setq roots (nreverse roots))
    (dolist (root roots)
      (dolist (rs (cub--walk-rs-files root))
        (let ((rel (cub--relative-posix-raw rs repo)))
          (unless (gethash rel seen)
            (puthash rel t seen)
            (let* ((row (cub--analyze-rust-file rs rel))
                   (is-active (if (gethash rel active-set) t :false)))
              (push (cons `("active_product" . ,is-active) row) files-data))))))
    (setq files-data (nreverse files-data))
    (let* ((summary (cub--summarize-rows files-data))
           (active-rows (cl-remove-if-not (lambda (r) (eq (cdr (assoc "active_product" r)) t)) files-data))
           (inactive-rows (cl-remove-if (lambda (r) (eq (cdr (assoc "active_product" r)) t)) files-data))
           (active-product (cub--summarize-rows active-rows))
           (inactive-sources (cub--summarize-rows inactive-rows)))
      `(("active_product" . ,active-product)
        ("files" . ,(cub--json-array files-data))
        ("inactive_sources" . ,inactive-sources)
        ("schema" . "femacs-unsafe-boundary-v1")
        ("summary" . ,summary)
        ("workspace_members" . ,(cub--json-array workspace-members))))))

(defun cub--check-nm-symbols (nm-lines kind native-comp require-modules)
  "Validate single-VM-state uniqueness and required ABI exports from nm lines."
  (let ((errors nil)
        (defined-unmangled (make-hash-table :test 'equal))
        (defined-any (make-hash-table :test 'equal))
        (mangled-counts (make-hash-table :test 'equal)))
    (dolist (key '("dump_hooks" "nr_dump_hooks" "main_thread"))
      (puthash key 0 mangled-counts))
    (dolist (line nm-lines)
      (let ((parts (split-string line "[ \t]+" t)))
        (when parts
          (cond
           ((and (= (length parts) 2) (member (car parts) '("U" "u")))
            nil)
           ((>= (length parts) 3)
            (let* ((sym-type (nth 1 parts))
                   (raw-sym (nth 2 parts))
                   (sym (if (string-prefix-p "_" raw-sym) (substring raw-sym 1) raw-sym)))
              (unless (member sym-type '("U" "u"))
                (puthash sym t defined-any)
                (puthash sym (1+ (gethash sym defined-unmangled 0)) defined-unmangled)
                (when (string-prefix-p "_RNv" sym)
                  (dolist (key '("dump_hooks" "nr_dump_hooks" "main_thread"))
                    (let ((needle (format "%d%s" (length key) key)))
                      (when (string-suffix-p needle sym)
                        (puthash key (1+ (gethash key mangled-counts 0)) mangled-counts))))))))))))
    (let ((lispsym-count (gethash "lispsym" defined-unmangled 0)))
      (when (/= lispsym-count 1)
        (push (format "expected exactly 1 defined `lispsym' instance, found %d" lispsym-count)
              errors)))
    (let ((vmain-count (gethash "Vmain_thread" defined-unmangled 0)))
      (when (> vmain-count 1)
        (push (format "duplicate VM singleton `Vmain_thread': found %d instances" vmain-count)
              errors)))
    (dolist (key '("dump_hooks" "nr_dump_hooks" "main_thread"))
      (let ((total (+ (gethash key mangled-counts 0) (gethash key defined-unmangled 0))))
        (when (> total 1)
          (push (format "duplicate VM/pdumper static `%s' across crates: found %d instances"
                        key total)
                errors))))
    (when (and require-modules (not (gethash "Fmodule_load" defined-any)))
      (push "dynamic module entrypoint `Fmodule_load' missing from linked binary" errors))
    (when (and (string= kind "cocoa")
               (not (gethash "ns_term_init" defined-any))
               (not (gethash "Fx_open_connection" defined-any)))
      (push "Cocoa display initialization entrypoints missing from linked binary" errors))
    (when native-comp
      (dolist (req cub--native-comp-required-exports)
        (unless (gethash req defined-any)
          (push (format "native-comp required helper `%s' missing from linked binary" req) errors))))
    (nreverse errors)))

(defun cub--inspect-binary (binary kind native-comp require-modules)
  "Inspect BINARY using `nm' and validate ABI/singleton invariants."
  (if (not (file-regular-p binary))
      (list (format "binary does not exist: %s" binary))
    (with-temp-buffer
      (let ((rc (call-process "nm" nil (list t nil) nil (expand-file-name binary))))
        (if (/= rc 0)
            (list (format "nm failed on %s: exit %d" binary rc))
          (cub--check-nm-symbols (cub--split-lines-python (buffer-string))
                                 kind native-comp require-modules))))))

(defun cub--json-normalize (val)
  "Convert parsed JSON hash-tables to string-keyed alists."
  (cond
   ((hash-table-p val)
    (let ((pairs nil))
      (maphash (lambda (k v)
                 (push (cons k (cub--json-normalize v)) pairs))
               val)
      (nreverse pairs)))
   ((consp val)
    (mapcar #'cub--json-normalize val))
   (t val)))

(defun cub--parse-json-file (path)
  "Parse JSON file at PATH into nested string-keyed alists."
  (cub--json-normalize
   (json-parse-string (cub--read-text path)
                      :object-type 'hash-table
                      :array-type 'list
                      :null-object nil
                      :false-object :false)))

(defun cub--row-has-unsafe-p (row)
  "Return non-nil if Rust file metrics ROW contains unsafe or FFI items."
  (or (> (cdr (assoc "unsafe_fn_defs" row)) 0)
      (> (cdr (assoc "unsafe_blocks" row)) 0)
      (> (cdr (assoc "extern_c_blocks" row)) 0)
      (> (cdr (assoc "unsafe_attrs" row)) 0)
      (> (cdr (assoc "unsafe_impl_traits" row)) 0)))

(defun cub--validate-manifest (repo report manifest-path)
  "Validate manifest at MANIFEST-PATH against REPORT across REPO."
  (if (not (file-regular-p manifest-path))
      (list (format "manifest file does not exist: %s" manifest-path))
    (let* ((manifest (cub--parse-json-file manifest-path))
           (schema (cdr (assoc "schema" manifest)))
           (files (cub--unwrap-json-array (cdr (assoc "files" report))))
           (errors nil))
      (unless (equal schema "femacs-unsafe-boundary-manifest-v1")
        (push (format "unexpected manifest schema: %s" schema) errors))
      (dolist (prefix (cdr (assoc "forbid_unsafe_modules" manifest)))
        (let* ((trimmed (if (string-suffix-p "/" prefix)
                            (substring prefix 0 (1- (length prefix)))
                          prefix))
               (slash-prefix (concat trimmed "/"))
               (matched (cl-remove-if-not
                         (lambda (f)
                           (let ((file (cdr (assoc "file" f))))
                             (or (string= file prefix)
                                 (string-prefix-p slash-prefix file))))
                         files)))
          (if (not matched)
              (push (format "manifest forbid_unsafe_modules entry matched no Rust files: %s" prefix)
                    errors)
            (unless (cl-some (lambda (f) (eq (cdr (assoc "forbid_unsafe_code" f)) t)) matched)
              (push (format "manifest forbid_unsafe_modules entry lacks `#![forbid(unsafe_code)]': %s"
                            prefix)
                    errors))
            (dolist (f matched)
              (when (cub--row-has-unsafe-p f)
                (push (format "manifest forbid_unsafe_modules entry contains unsafe/FFI items: %s"
                              (cdr (assoc "file" f)))
                      errors))))))
      (let* ((req-root-fields '("id" "origin" "registration" "liveness"
                                "release" "thread_callback_boundary"
                                "anchor_file" "anchor_pattern"))
             (root-cats (cdr (assoc "root_categories" manifest)))
             (case-fold-search nil))
        (when (< (length root-cats) 9)
          (push (format "expected >= 9 root_categories in manifest, found %d" (length root-cats))
                errors))
        (dolist (entry root-cats)
          (let ((eid (or (cdr (assoc "id" entry)) "?")))
            (dolist (k req-root-fields)
              (when (string-empty-p (string-trim (format "%s" (or (cdr (assoc k entry)) ""))))
                (push (format "root_categories entry `%s' missing `%s'" eid k) errors)))
            (let* ((af-rel (or (cdr (assoc "anchor_file" entry)) ""))
                   (af (expand-file-name af-rel repo))
                   (pat (or (cdr (assoc "anchor_pattern" entry)) "")))
              (cond
               ((not (file-regular-p af))
                (push (format "root_categories `%s' anchor_file missing: %s" eid af) errors))
               ((and (not (string-empty-p pat))
                     (not (string-match-p (regexp-quote pat) (cub--read-text af))))
                (push (format "root_categories `%s' anchor_pattern `%s' not found in %s"
                              eid pat af-rel)
                      errors)))))))
      (let ((scans (cdr (assoc "conservative_scans" manifest)))
            (case-fold-search nil))
        (if (not scans)
            (push "manifest conservative_scans must not be empty" errors)
          (dolist (sc scans)
            (let ((sym (or (cdr (assoc "symbol" sc)) "?"))
                  (status (cdr (assoc "status" sc))))
              (dolist (k '("symbol" "file" "status" "anchor_pattern" "justification"))
                (when (string-empty-p (string-trim (format "%s" (or (cdr (assoc k sc)) ""))))
                  (push (format "conservative_scans entry `%s' missing `%s'" sym k) errors)))
              (unless (member status '("retained_hybrid" "retired_in_u4"))
                (push (format "conservative_scans `%s' invalid status: %s" sym status) errors))
              (let* ((sf-rel (or (cdr (assoc "file" sc)) ""))
                     (sf (expand-file-name sf-rel repo))
                     (pat (or (cdr (assoc "anchor_pattern" sc)) "")))
                (cond
                 ((not (file-regular-p sf))
                  (push (format "conservative_scans `%s' file missing: %s" sym sf) errors))
                 ((and (not (string-empty-p pat))
                       (not (string-match-p (regexp-quote pat) (cub--read-text sf))))
                  (push (format "conservative_scans `%s' anchor `%s' not found in %s"
                                sym pat sf-rel)
                        errors))))))))
      (let* ((isolated (cdr (assoc "isolated_unsafe_boundaries" manifest)))
             (actual-set (make-hash-table :test 'equal))
             (isolated-set (make-hash-table :test 'equal))
             (unlisted nil)
             (stale nil)
             (req-bfields '("boundary_class" "caller" "ownership" "invariant" "failure_path")))
        (dolist (r files)
          (when (and (eq (cdr (assoc "active_product" r)) t)
                     (cub--row-has-unsafe-p r))
            (puthash (cdr (assoc "file" r)) t actual-set)))
        (dolist (pair isolated)
          (puthash (car pair) t isolated-set))
        (maphash (lambda (k _v)
                   (unless (gethash k isolated-set)
                     (push k unlisted)))
                 actual-set)
        (maphash (lambda (k _v)
                   (unless (gethash k actual-set)
                     (push k stale)))
                 isolated-set)
        (setq unlisted (sort unlisted #'string<))
        (setq stale (sort stale #'string<))
        (when unlisted
          (push (format "active files with unsafe/FFI items missing from isolated_unsafe_boundaries: %s"
                        (cub--json-inline-list unlisted))
                errors))
        (when stale
          (push (format "stale/non-unsafe entries in isolated_unsafe_boundaries: %s"
                        (cub--json-inline-list stale))
                errors))
        (dolist (pair (sort (copy-sequence isolated) (lambda (a b) (string< (car a) (car b)))))
          (let ((rel (car pair))
                (meta (cdr pair)))
            (dolist (k req-bfields)
              (when (or (not (listp meta))
                        (string-empty-p (string-trim (format "%s" (or (cdr (assoc k meta)) "")))))
                (push (format "isolated_unsafe_boundaries[%s] missing `%s'" rel k) errors))))))
      (nreverse errors))))

(defun cub--check-active-thresholds (active-product require-zero-static-mut min-forbid-files)
  "Enforce active_product `static_mut_items' and `forbid_unsafe_files' bounds."
  (let ((errs nil)
        (stat-mut (or (cdr (assoc "static_mut_items" active-product)) 0))
        (forbid (or (cdr (assoc "forbid_unsafe_files" active-product)) 0)))
    (when (and require-zero-static-mut (> stat-mut 0))
      (push (format "found %d active `static mut' item(s); expected 0" stat-mut) errs))
    (when (and min-forbid-files (< forbid min-forbid-files))
      (push (format "active `forbid_unsafe_files' = %d < required %d" forbid min-forbid-files)
            errs))
    (nreverse errs)))

(defun cub--json-array (items)
  "Tag ITEMS list explicitly so JSON serialization distinguishes arrays."
  (cons 'cub--array items))

(defun cub--unwrap-json-array (val)
  "Return list elements from tagged JSON array VAL or plain list."
  (if (and (consp val) (eq (car val) 'cub--array))
      (cdr val)
    val))

(defun cub--json-inline-list (items)
  "Format string ITEMS like Python list repr for diagnostic strings."
  (concat "[" (mapconcat (lambda (s) (format "'%s'" s)) items ", ") "]"))

(defun cub--json-encode (val &optional indent sort-keys)
  "Serialize VAL into pretty-printed JSON with INDENT depth (2-space steps)."
  (let ((lvl (or indent 0)))
    (cond
     ((eq val t) "true")
     ((eq val :false) "false")
     ((null val) "{}")
     ((stringp val) (json-serialize val))
     ((numberp val) (number-to-string val))
     ((and (consp val) (eq (car val) 'cub--array))
      (let ((elems (cdr val)))
        (if (null elems)
            "[]"
          (let ((inner (make-string (+ lvl 2) ?\s))
                (close (make-string lvl ?\s)))
            (concat "[\n"
                    (mapconcat (lambda (x) (concat inner (cub--json-encode x (+ lvl 2) sort-keys)))
                               elems ",\n")
                    "\n" close "]")))))
     ((listp val)
      (let* ((pairs (copy-sequence val))
             (ordered (if sort-keys
                          (sort pairs (lambda (a b) (string< (car a) (car b))))
                        pairs))
             (inner (make-string (+ lvl 2) ?\s))
             (close (make-string lvl ?\s)))
        (concat "{\n"
                (mapconcat (lambda (kv)
                             (concat inner
                                     (json-serialize (car kv))
                                     ": "
                                     (cub--json-encode (cdr kv) (+ lvl 2) sort-keys)))
                           ordered ",\n")
                "\n" close "}")))
     (t (error "Unsupported JSON value: %S" val)))))

(defun cub--run-selftest ()
  "Execute built-in self-tests for unsafe-boundary checks."
  (let ((failures 0))
    (cl-flet ((run-case (name fn)
                (let ((t0 (float-time)))
                  (condition-case err
                      (progn
                        (funcall fn)
                        (princ (format "CASE %s seconds=%.6f status=passed\n"
                                       name (- (float-time) t0))))
                    (error
                     (setq failures (1+ failures))
                     (princ (format "CASE %s seconds=%.6f status=failed error=%S\n"
                                    name (- (float-time) t0) err))))))
              (with-tmp-dir (fn)
                (let ((tmp (make-temp-file "cub-el-test-" t)))
                  (unwind-protect
                      (funcall fn tmp)
                    (delete-directory tmp t)))))
      (run-case "source_metrics_and_foreign_decl_separation"
                (lambda ()
                  (with-tmp-dir
                   (lambda (tmp)
                     (let ((p (expand-file-name "sample.rs" tmp)))
                       (cub--write-text
                        p
                        (concat
                         "#![allow(static_mut_refs, unsafe_op_in_unsafe_fn)]\n"
                         "include!(\"include/config.rs\");\n"
                         "include!(\"include/lisp.rs\");\n"
                         "unsafe extern \"C\" { pub fn foreign_call(x: i32) -> i32; }\n"
                         "static mut COUNTER: i32 = 0;\n"
                         "pub unsafe extern \"C\" fn exported(x: i32) -> i32 {\n"
                         "    // SAFETY: single-threaded test fixture.\n"
                         "    unsafe { COUNTER += foreign_call(x); COUNTER }\n"
                         "}\n"
                         "pub fn pure_add(a: i32, b: i32) -> i32 { a + b }\n"))
                       (let ((res (cub--analyze-rust-file p "src/sample.rs")))
                         (cl-assert (eq (cdr (assoc "allow_unsafe_op_in_unsafe_fn" res)) t))
                         (cl-assert (eq (cdr (assoc "allow_static_mut_refs" res)) t))
                         (cl-assert (eq (cdr (assoc "forbid_unsafe_code" res)) :false))
                         (cl-assert (= (cdr (assoc "fn_defs" res)) 2))
                         (cl-assert (= (cdr (assoc "unsafe_fn_defs" res)) 1))
                         (cl-assert (= (cdr (assoc "extern_c_fn_defs" res)) 1))
                         (cl-assert (= (cdr (assoc "extern_c_blocks" res)) 1))
                         (cl-assert (= (cdr (assoc "unsafe_blocks" res)) 1))
                         (cl-assert (= (cdr (assoc "safety_documented_blocks" res)) 1))
                         (cl-assert (= (cdr (assoc "static_mut_items" res)) 1))
                         (cl-assert (= (cdr (assoc "generated_includes" res)) 1))
                         (cl-assert (= (cdr (assoc "stitching_includes" res)) 1))))))))
      (run-case "forbid_unsafe_ignores_string_literals"
                (lambda ()
                  (with-tmp-dir
                   (lambda (tmp)
                     (let ((p (expand-file-name "pure.rs" tmp))
                           (p-attr (expand-file-name "attr.rs" tmp)))
                       (cub--write-text
                        p
                        (concat "#![forbid(unsafe_code)]\n"
                                "const NOTE: &str = \"unsafe fn fake() {}\";\n"
                                "pub fn sum(xs: &[u32]) -> u32 { xs.iter().sum() }\n"))
                       (let ((res (cub--analyze-rust-file p "crates/pure.rs")))
                         (cl-assert (eq (cdr (assoc "forbid_unsafe_code" res)) t))
                         (cl-assert (= (cdr (assoc "unsafe_fn_defs" res)) 0))
                         (cl-assert (= (cdr (assoc "unsafe_blocks" res)) 0))
                         (cl-assert (= (cdr (assoc "unsafe_attrs" res)) 0))
                         (cl-assert (= (cdr (assoc "unsafe_impl_traits" res)) 0)))
                       (cub--write-text
                        p-attr
                        "#![forbid(unsafe_code)]\n#[unsafe(no_mangle)]\npub extern \"C\" fn f() {}\n")
                       (let ((res-attr (cub--analyze-rust-file p-attr "crates/attr.rs")))
                         (cl-assert (= (cdr (assoc "unsafe_attrs" res-attr)) 1))))))))
      (run-case "nm_duplicate_vm_state_and_abi_gate"
                (lambda ()
                  (let* ((good-nm '("000000010035d7a8 B _lispsym"
                                    "00000001001b35d4 T _Fmodule_load"
                                    "00000001004159d8 b __RNvCs111_7pdumper10dump_hooks"))
                         (dup-nm (append good-nm
                                         '("00000001005159d8 b __RNvCs222_5other10dump_hooks"
                                           "000000010065d7a8 B _lispsym")))
                         (errs (cub--check-nm-symbols dup-nm "terminal" nil t)))
                    (cl-assert (null (cub--check-nm-symbols good-nm "terminal" nil t)))
                    (cl-assert (= (length errs) 2)))))
      (run-case "comment_and_string_includes_ignored"
                (lambda ()
                  (with-tmp-dir
                   (lambda (tmp)
                     (let ((p (expand-file-name "driver.rs" tmp)))
                       (cub--write-text
                        p
                        (concat "// comment mentioning include!(\"include/lisp.rs\");\n"
                                "/* block comment include!(\"other.rs\"); */\n"
                                "pub fn emit() -> String { format!(\"include!({:?});\", \"foo.rs\") }\n"))
                       (let ((res (cub--analyze-rust-file p "femacs-build/src/driver.rs")))
                         (cl-assert (= (cdr (assoc "stitching_includes" res)) 0))
                         (cl-assert (= (cdr (assoc "generated_includes" res)) 0))))))))
      (run-case "manifest_allowlist_and_anchor_gate"
                (lambda ()
                  (with-tmp-dir
                   (lambda (tmp)
                     (cub--write-text (expand-file-name "pure.rs" tmp)
                                      "#![forbid(unsafe_code)]\npub fn ok() -> i32 { 1 }\n")
                     (cub--write-text (expand-file-name "bound.rs" tmp)
                                      "pub unsafe fn raw() {\n    // SAFETY: test\n    unsafe {}\n}\n")
                     (let* ((f1 (cons '("active_product" . t)
                                      (cub--analyze-rust-file (expand-file-name "pure.rs" tmp) "pure.rs")))
                            (f2 (cons '("active_product" . t)
                                      (cub--analyze-rust-file (expand-file-name "bound.rs" tmp) "bound.rs")))
                            (fake-report `(("files" . ,(cub--json-array (list f1 f2)))))
                            (mf (expand-file-name "manifest.json" tmp))
                            (cats (let ((res nil))
                                    (dotimes (i 9)
                                      (push `(("id" . ,(format "cat%d" i))
                                              ("origin" . "o")
                                              ("registration" . "r")
                                              ("liveness" . "l")
                                              ("release" . "rel")
                                              ("thread_callback_boundary" . "t")
                                              ("anchor_file" . "bound.rs")
                                              ("anchor_pattern" . "pub unsafe fn raw"))
                                            res))
                                    (cub--json-array (nreverse res))))
                            (good `(("schema" . "femacs-unsafe-boundary-manifest-v1")
                                    ("forbid_unsafe_modules" . ,(cub--json-array '("pure.rs")))
                                    ("root_categories" . ,cats)
                                    ("conservative_scans" . ,(cub--json-array
                                                              `((("symbol" . "raw")
                                                                 ("file" . "bound.rs")
                                                                 ("status" . "retained_hybrid")
                                                                 ("anchor_pattern" . "pub unsafe fn raw")
                                                                 ("justification" . "documented")))))
                                    ("isolated_unsafe_boundaries" .
                                     (("bound.rs" . (("boundary_class" . "test")
                                                     ("caller" . "c")
                                                     ("ownership" . "o")
                                                     ("invariant" . "i")
                                                     ("failure_path" . "f"))))))))
                       (cub--write-text mf (cub--json-encode good 0 nil))
                       (cl-assert (null (cub--validate-manifest tmp fake-report mf)))
                       (let ((bad (mapcar (lambda (kv)
                                            (if (string= (car kv) "isolated_unsafe_boundaries")
                                                '("isolated_unsafe_boundaries" . nil)
                                              kv))
                                          good)))
                         (cub--write-text mf (cub--json-encode bad 0 nil))
                         (let ((errs (cub--validate-manifest tmp fake-report mf)))
                           (cl-assert (cl-some (lambda (e)
                                                 (string-match-p "missing from isolated_unsafe_boundaries" e))
                                               errs)))))))))
      (run-case "line_continuation_and_formfeed_newline_preservation"
                (lambda ()
                  (with-tmp-dir
                   (lambda (tmp)
                     (let ((p (expand-file-name "term_sample.rs" tmp)))
                       (cub--write-text
                        p
                        (concat "const MSG: &str = \"first\\\nsecond\";\n"
                                "\f\n"
                                "pub unsafe fn after_formfeed() {\n"
                                "    // SAFETY: line index stays aligned across \\\\n and ^L.\n"
                                "    unsafe {}\n"
                                "}\n"))
                       (let ((res (cub--analyze-rust-file p "src/term_sample.rs")))
                         (cl-assert (= (cdr (assoc "unsafe_blocks" res)) 1))
                         (cl-assert (= (cdr (assoc "safety_documented_blocks" res)) 1))))))))
      (run-case "zero_static_mut_and_min_forbid_gates"
                (lambda ()
                  (let* ((sample '(("forbid_unsafe_files" . 143)
                                   ("allow_unsafe_op_files" . 0)
                                   ("allow_static_mut_refs_files" . 0)
                                   ("unsafe_blocks" . 10)
                                   ("safety_documented_blocks" . 10)
                                   ("static_mut_items" . 0)
                                   ("stitching_includes" . 0)))
                         (reg-mut (cons '("static_mut_items" . 2) sample))
                         (reg-forbid (cons '("forbid_unsafe_files" . 140) sample))
                         (errs-mut (cub--check-active-thresholds reg-mut t 143))
                         (errs-forbid (cub--check-active-thresholds reg-forbid t 143)))
                    (cl-assert (null (cub--check-active-thresholds sample t 143)))
                    (cl-assert (= (length errs-mut) 1))
                    (cl-assert (string-match-p "static mut" (car errs-mut)))
                    (cl-assert (= (length errs-forbid) 1))
                    (cl-assert (string-match-p "forbid_unsafe_files" (car errs-forbid)))))))
    (if (> failures 0) 1 0)))

(defun cub--main (argv)
  "CLI entrypoint for `check-unsafe-boundary.el'."
  (let ((repo (cub--repo-root))
        (selftest nil)
        (out-path nil)
        (baseline-path nil)
        (ratchet nil)
        (manifest-path nil)
        (require-no-file-allows nil)
        (require-100pct-safety-docs nil)
        (require-zero-active-stitching nil)
        (require-zero-static-mut nil)
        (min-forbid-files nil)
        (require-forbid nil)
        (binary nil)
        (kind "terminal")
        (native-comp nil)
        (require-modules nil)
        (args argv))
    (while args
      (let ((a (pop args)))
        (cond
         ((or (string= a "-h") (string= a "--help"))
          (princ "Usage: check-unsafe-boundary.el [OPTIONS]\n")
          (kill-emacs 0))
         ((string= a "--repo")
          (setq repo (or (pop args) (error "Missing argument for --repo"))))
         ((string= a "--selftest")
          (setq selftest t))
         ((string= a "--out")
          (setq out-path (or (pop args) (error "Missing argument for --out"))))
         ((string= a "--baseline")
          (setq baseline-path (or (pop args) (error "Missing argument for --baseline"))))
         ((string= a "--ratchet")
          (setq ratchet t))
         ((string= a "--manifest")
          (setq manifest-path (or (pop args) (error "Missing argument for --manifest"))))
         ((string= a "--require-no-file-allows")
          (setq require-no-file-allows t))
         ((string= a "--require-100pct-safety-docs")
          (setq require-100pct-safety-docs t))
         ((string= a "--require-zero-active-stitching")
          (setq require-zero-active-stitching t))
         ((string= a "--require-zero-static-mut")
          (setq require-zero-static-mut t))
         ((string= a "--min-forbid-files")
          (setq min-forbid-files
                (string-to-number (or (pop args) (error "Missing argument for --min-forbid-files")))))
         ((string= a "--require-forbid")
          (push (or (pop args) (error "Missing argument for --require-forbid")) require-forbid))
         ((string= a "--binary")
          (setq binary (or (pop args) (error "Missing argument for --binary"))))
         ((string= a "--kind")
          (setq kind (or (pop args) (error "Missing argument for --kind")))
          (unless (member kind '("terminal" "cocoa"))
            (error "Invalid --kind: %s" kind)))
         ((string= a "--native-comp")
          (setq native-comp t))
         ((string= a "--require-modules")
          (setq require-modules t))
         (t
          (error "Unknown option: %s" a)))))
    (setq require-forbid (nreverse require-forbid))
    (if selftest
        (cub--run-selftest)
      (let* ((repo-resolved (directory-file-name (file-truename repo)))
             (report (cub--collect-repo-metrics repo-resolved))
             (summary (cdr (assoc "summary" report)))
             (active-product (cdr (assoc "active_product" report)))
             (files (cub--unwrap-json-array (cdr (assoc "files" report))))
             (errors nil))
        (when require-no-file-allows
          (let ((allow-op (cdr (assoc "allow_unsafe_op_files" active-product)))
                (allow-mut (cdr (assoc "allow_static_mut_refs_files" active-product))))
            (when (> allow-op 0)
              (push (format "found %d active file(s) with #![allow(unsafe_op_in_unsafe_fn)]"
                            allow-op)
                    errors))
            (when (> allow-mut 0)
              (push (format "found %d active file(s) with #![allow(static_mut_refs)]"
                            allow-mut)
                    errors))))
        (when require-100pct-safety-docs
          (let ((undoc (- (cdr (assoc "unsafe_blocks" active-product))
                          (cdr (assoc "safety_documented_blocks" active-product)))))
            (when (> undoc 0)
              (push (format "found %d active `unsafe { ... }' block(s) without `SAFETY:' contract comments"
                            undoc)
                    errors))))
        (dolist (e (cub--check-active-thresholds active-product require-zero-static-mut min-forbid-files))
          (push e errors))
        (when manifest-path
          (dolist (e (cub--validate-manifest repo-resolved report (file-truename manifest-path)))
            (push e errors)))
        (when (and require-zero-active-stitching
                   (> (cdr (assoc "stitching_includes" active-product)) 0))
          (let ((bad nil))
            (dolist (r files)
              (when (and (eq (cdr (assoc "active_product" r)) t)
                         (> (cdr (assoc "stitching_includes" r)) 0))
                (push (cdr (assoc "file" r)) bad)))
            (push (format "found %d stitching include!(...) in active product files: %s"
                          (cdr (assoc "stitching_includes" active-product))
                          (cub--json-inline-list (nreverse bad)))
                  errors)))
        (dolist (prefix require-forbid)
          (let* ((trimmed (if (string-suffix-p "/" prefix)
                              (substring prefix 0 (1- (length prefix)))
                            prefix))
                 (slash-prefix (concat trimmed "/"))
                 (matched (cl-remove-if-not
                           (lambda (f)
                             (let ((file (cdr (assoc "file" f))))
                               (or (string= file prefix)
                                   (string-prefix-p slash-prefix file))))
                           files)))
            (if (not matched)
                (push (format "--require-forbid target matched no Rust files: %s" prefix) errors)
              (unless (cl-some (lambda (f) (eq (cdr (assoc "forbid_unsafe_code" f)) t)) matched)
                (push (format "--require-forbid target lacks `#![forbid(unsafe_code)]': %s" prefix)
                      errors))
              (dolist (f matched)
                (when (cub--row-has-unsafe-p f)
                  (push (format "--require-forbid target contains unsafe/FFI items: %s"
                                (cdr (assoc "file" f)))
                        errors))))))
        (when baseline-path
          (let* ((base (cub--parse-json-file baseline-path))
                 (base-sum (cdr (assoc "summary" base)))
                 (deltas (mapcar (lambda (kv)
                                   (cons (car kv)
                                         (- (cdr kv) (or (cdr (assoc (car kv) base-sum)) 0))))
                                 (cl-remove-if-not (lambda (kv) (integerp (cdr kv))) summary))))
            (setq report (append report `(("baseline_deltas" . ,deltas))))
            (let ((base-act (cdr (assoc "active_product" base))))
              (when (listp base-act)
                (let ((act-deltas
                       (mapcar (lambda (kv)
                                 (cons (car kv)
                                       (- (cdr kv) (or (cdr (assoc (car kv) base-act)) 0))))
                               (cl-remove-if-not (lambda (kv) (integerp (cdr kv)))
                                                  active-product))))
                  (setq report (append report `(("active_baseline_deltas" . ,act-deltas)))))))
            (when ratchet
              (dolist (key '("allow_unsafe_op_files"
                             "allow_static_mut_refs_files"
                             "unsafe_fn_defs"
                             "static_mut_items"
                             "stitching_includes"))
                (let ((delta (or (cdr (assoc key deltas)) 0)))
                  (when (> delta 0)
                    (push (format "metric `%s' regressed above baseline by +%d" key delta)
                          errors)))))))
        (when binary
          (let ((bin-errors (cub--inspect-binary binary kind native-comp require-modules)))
            (setq report (append report
                                 `(("binary_check" . (("binary" . ,binary)
                                                      ("errors" . ,(cub--json-array bin-errors))
                                                      ("kind" . ,kind))))))
            (dolist (e bin-errors)
              (push e errors))))
        (setq errors (nreverse errors))
        (setq report (append report `(("errors" . ,(cub--json-array errors)))))
        (when out-path
          (cub--write-text out-path (concat (cub--json-encode report 0 t) "\n")))
        (princ (concat (cub--json-encode
                        `(("active_product" . ,active-product)
                          ("summary" . ,summary)
                          ("error_count" . ,(length errors))
                          ("errors" . ,(cub--json-array errors)))
                        0 nil)
                       "\n"))
        (if errors 1 0)))))

(defvar cub--library-only nil
  "When non-nil, suppress CLI auto-execution on load.")

(when (and noninteractive (not cub--library-only))
  (let ((args command-line-args-left))
    (setq command-line-args-left nil)
    (kill-emacs (cub--main args))))

;;; check-unsafe-boundary.el ends here
