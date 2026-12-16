;;; check-ledger-ticks.el --- Verify porting ledgers never tick absent functions -*- lexical-binding: t; -*-

;;; Commentary:
;; Pure FEmacs `elisp' replacement for `tools/check-ledger-ticks.py'.
;; Verifies every `- [x] NAME' entry under a `## Functions ...' heading in
;; `docs/ports/*.md' appears in the mapped `.rs' target (or satisfies documented
;; P-480/P-481/P-486/P-489 safe-Rust helper rules). Supports `--selftest' / `--self-test'.

;;; Code:

(require 'cl-lib)

(defconst fe-ticks--row-re
  "^| `\\([^`]+\\)` | [0-9,]+ | `\\([^`]+\\)` | [0-9,]+ |$")

(defconst fe-ticks--tick-re
  "^[ \t]*- \\[x\\][ \t]+\\([A-Za-z_][A-Za-z0-9_]*\\)\\(.*\\)$")

(defconst fe-ticks--modernized-internal-inlines
  '(("src/json.rs" . "json_make_object_workspace_for")
    ("src/json.rs" . "json_byte_workspace_put")))

(defun fe-ticks--repo-root ()
  "Resolve repository root cleanly."
  (let* ((this-file (or load-file-name
                        (and (boundp 'byte-compile-current-file)
                             byte-compile-current-file)
                        (expand-file-name "tools/check-ledger-ticks.el"
                                          default-directory)))
         (tools-dir (directory-file-name (file-name-directory this-file)))
         (parent (directory-file-name (file-name-directory tools-dir))))
    (if (file-exists-p (expand-file-name "Cargo.toml" parent))
        parent
      (directory-file-name (expand-file-name default-directory)))))

(defun fe-ticks--read-file (path)
  "Read text of PATH safely."
  (with-temp-buffer
    (insert-file-contents path)
    (buffer-string)))

(defun fe-ticks--rows (repo)
  "Parse `(REF . TARGET)' rows for `.rs' targets in REPO's `docs/port-map.md'."
  (let ((case-fold-search nil)
        (out nil)
        (text (fe-ticks--read-file (expand-file-name "docs/porting/port-map.md" repo))))
    (dolist (line (split-string text "\n" nil))
      (when (string-match fe-ticks--row-re line)
        (let ((ref (match-string 1 line))
              (target (match-string 2 line)))
          (when (string-suffix-p ".rs" target)
            (push (cons ref target) out)))))
    (nreverse out)))

(defun fe-ticks--ledger-for (repo target rows-list all-refs)
  "Return ledger path under REPO's `docs/ports/' for TARGET, or nil."
  (let* ((clean (directory-file-name target))
         (dir-raw (file-name-directory clean))
         (dir (if dir-raw (directory-file-name dir-raw) "."))
         (stem (file-name-sans-extension (file-name-nondirectory clean)))
         (base-name (if (string= dir ".") "." (file-name-nondirectory dir)))
         (is-include (string= base-name "include"))
         (eff-dir (if is-include
                      (let ((up (file-name-directory dir)))
                        (if up (directory-file-name up) "."))
                    dir))
         (prefix (if (string= eff-dir ".")
                     ""
                   (concat (replace-regexp-in-string "/" "-" eff-dir) "-")))
         (candidates (list (concat prefix stem ".md")
                           (concat stem ".md"))))
    (when is-include
      (setq candidates (list (concat prefix "include-" stem ".md")
                             (concat "include-" stem ".md")))
      (let* ((ref (car (cl-find-if (lambda (pair) (string= (cdr pair) target))
                                   rows-list)))
             (sibling (and ref
                           (string-suffix-p ".h" ref)
                           (concat (substring ref 0 -2) ".c"))))
        (when (or (null sibling) (not (gethash sibling all-refs)))
          (setq candidates (append candidates
                                   (list (concat prefix stem ".md")
                                         (concat stem ".md")))))))
    (let ((dedup nil))
      (dolist (c candidates)
        (unless (member c dedup)
          (push c dedup)))
      (setq dedup (nreverse dedup))
      (let ((ledgers-dir (expand-file-name "docs/porting/ports" repo))
            (found nil))
        (while (and dedup (null found))
          (let ((cand (expand-file-name (pop dedup) ledgers-dir)))
            (when (file-regular-p cand)
              (setq found cand))))
        found))))

(defun fe-ticks--ticked-functions (text)
  "Return alist (NAME . IS-STATIC) of ticked items under Functions in TEXT."
  (let ((case-fold-search nil)
        (out nil)
        (in-functions nil))
    (dolist (line (split-string text "\n" nil))
      (if (or (string-prefix-p "## " line)
              (string-prefix-p "### " line))
          (setq in-functions (not (null (string-match-p "function" (downcase line)))))
        (when (and in-functions (string-match fe-ticks--tick-re line))
          (let* ((name (match-string 1 line))
                 (rest (match-string 2 line))
                 (is-static (not (null (string-match-p (regexp-quote "static") rest))))
                 (entry (assoc name out)))
            (if entry
                (setcdr entry (and (cdr entry) is-static))
              (push (cons name is-static) out))))))
    out))

(defun fe-ticks--modernized-safe-helper-p (target target-text name is-static)
  "Return non-nil when NAME is retired in TARGET via P-480/P-481/P-486/P-489 rules."
  (let ((case-fold-search nil))
    (cond
     ((and (string-prefix-p "lib-src/" target)
           (string-match-p (regexp-quote "#![forbid(unsafe_code)]") target-text))
      (not (string= name "main")))
     ((or (and (string-prefix-p "lib/" target)
               (string-match-p (regexp-quote "femacs_sys::") target-text))
          (string-match-p (regexp-quote "crate::safe_") target-text))
      (or is-static
          (not (null (member (cons target name)
                             fe-ticks--modernized-internal-inlines)))))
     (t nil))))

(defun fe-ticks--collect-rs-files (repo)
  "Return relative POSIX paths of all `.rs' files in REPO, skipping generated dirs."
  (let ((results nil)
        (skip '("target" "build" "dist" ".git" "emacs"))
        (stack (list "")))
    (while stack
      (let* ((rel-dir (pop stack))
             (abs-dir (if (string= rel-dir "")
                          repo
                        (expand-file-name rel-dir repo))))
        (dolist (entry (directory-files abs-dir nil nil t))
          (unless (member entry '("." ".."))
            (let* ((rel (if (string= rel-dir "") entry (concat rel-dir "/" entry)))
                   (abs (expand-file-name entry abs-dir)))
              (cond
               ((file-symlink-p abs) nil)
               ((file-directory-p abs)
                (unless (and (string= rel-dir "") (member entry skip))
                  (push rel stack)))
               ((and (file-regular-p abs) (string-suffix-p ".rs" entry))
                (push rel results))))))))
    (sort results #'string<)))

(defun fe-ticks--self-test ()
  "Run isolated unit checks for ledger parsing and modernized helper accounting."
  (let ((cases '(("a tick inside the function section is a claim"
                  "## Functions defined — 2\n- [x] foo  (line 3)\n- [ ] bar\n"
                  ("foo"))
                 ("a tick under another heading is not"
                  "## Macros defined — 1\n- [x] _GL_ATTRIBUTE_MALLOC\n"
                  nil)
                 ("the heading is read, not the order"
                  "## Functions defined\n- [ ] a\n- [x] b\n### Notes\n- [x] c\n"
                  ("b"))
                 ("an empty checklist has nothing to bind"
                  ""
                  nil)))
        (bad 0))
    (dolist (c cases)
      (let* ((desc (nth 0 c))
             (txt (nth 1 c))
             (want (nth 2 c))
             (got (sort (mapcar #'car (fe-ticks--ticked-functions txt)) #'string<))
             (ok (equal got want)))
        (princ (format "%s %s: %S\n" (if ok "ok  " "FAIL") desc got))
        (unless ok (setq bad (1+ bad)))))
    (let ((mod-ok
           (and (fe-ticks--modernized-safe-helper-p
                 "lib-src/emacsclient.rs" "#![forbid(unsafe_code)]\nfn main() {}" "decode_options" t)
                (not (fe-ticks--modernized-safe-helper-p
                      "lib-src/emacsclient.rs" "#![forbid(unsafe_code)]\nfn main() {}" "main" nil))
                (fe-ticks--modernized-safe-helper-p
                 "lib/sha256.rs" "use femacs_sys::sha256;" "set_uint32" t)
                (not (fe-ticks--modernized-safe-helper-p
                      "lib/sha256.rs" "use femacs_sys::sha256;" "sha256_buffer" nil))
                (fe-ticks--modernized-safe-helper-p
                 "src/casetab.rs" "crate::safe_casetab::set_case_table" "set_case_table" t)
                (not (fe-ticks--modernized-safe-helper-p
                      "src/casetab.rs" "crate::safe_casetab::Fcase_table_p" "Fcase_table_p" nil))
                (fe-ticks--modernized-safe-helper-p
                 "src/json.rs" "crate::safe_json::json_serialize" "json_make_object_workspace_for" nil)
                (not (fe-ticks--modernized-safe-helper-p
                      "src/json.rs" "crate::safe_json::json_serialize" "syms_of_json" nil)))))
      (princ (format "%s modernized safe-Rust helper accounting: %s\n"
                     (if mod-ok "ok  " "FAIL")
                     (if mod-ok "True" "False")))
      (unless mod-ok (setq bad (1+ bad))))
    (let* ((sample "macro_rules! FOO { }")
           (ok (and (string-match-p (regexp-quote "FOO") sample)
                    (not (string-match-p (regexp-quote "BAR") sample)))))
      (princ (format "%s the comparison is a name search: %s\n"
                     (if ok "ok  " "FAIL")
                     (if ok "True" "False")))
      (unless ok (setq bad (1+ bad))))
    (princ (format "%d cases, %d failures\n" (+ (length cases) 2) bad))
    (unless (eql bad 0)
      (kill-emacs 1))))

(defun fe-ticks-main (&optional argv)
  "Entrypoint for `tools/check-ledger-ticks.el'."
  (let* ((raw-args (or argv (copy-sequence command-line-args-left)))
         (_clear (unless argv (setq command-line-args-left nil)))
         (args (if (equal (car raw-args) "--") (cdr raw-args) raw-args)))
    (if (or (member "--selftest" args) (member "--self-test" args))
        (fe-ticks--self-test)
      (let* ((case-fold-search nil)
             (repo (fe-ticks--repo-root))
             (rows-list (fe-ticks--rows repo))
             (all-refs (make-hash-table :test #'equal))
             (read-count 0)
             (empty-count 0)
             (modernized-count 0)
             (unledgered nil)
             (missing nil)
             (repo-prefix (file-name-as-directory repo)))
        (dolist (pair rows-list)
          (puthash (car pair) t all-refs))
        (dolist (pair rows-list)
          (let* ((ref (car pair))
                 (target (cdr pair))
                 (ledger (fe-ticks--ledger-for repo target rows-list all-refs)))
            (if (null ledger)
                (push ref unledgered)
              (let ((names (fe-ticks--ticked-functions (fe-ticks--read-file ledger))))
                (cond
                 ((null names)
                  (setq empty-count (1+ empty-count)))
                 ((not (file-regular-p (expand-file-name target repo)))
                  nil)
                 (t
                  (setq read-count (1+ read-count))
                  (let* ((text (fe-ticks--read-file (expand-file-name target repo)))
                         (ledger-rel (string-remove-prefix repo-prefix ledger))
                         (sorted-names (sort (copy-sequence names)
                                             (lambda (a b) (string< (car a) (car b))))))
                    (dolist (item sorted-names)
                      (let ((name (car item))
                            (is-static (cdr item)))
                        (unless (string-match-p (regexp-quote name) text)
                          (if (fe-ticks--modernized-safe-helper-p target text name is-static)
                              (setq modernized-count (1+ modernized-count))
                            (push (list ref target ledger-rel name) missing))))))))))))
        (setq unledgered (nreverse unledgered))
        (setq missing (nreverse missing))
        (let ((where (make-hash-table :test #'equal))
              (wanted (make-hash-table :test #'equal))
              (wanted-count 0))
          (when missing
            (dolist (m missing)
              (let ((nm (nth 3 m)))
                (unless (gethash nm wanted)
                  (puthash nm t wanted)
                  (setq wanted-count (1+ wanted-count)))))
            (let ((rs-files (fe-ticks--collect-rs-files repo)))
              (while (and rs-files (> wanted-count 0))
                (let* ((posix (pop rs-files))
                       (text (fe-ticks--read-file (expand-file-name posix repo)))
                       (found-here nil))
                  (maphash
                   (lambda (nm _)
                     (when (string-match-p (regexp-quote nm) text)
                       (puthash nm posix where)
                       (push nm found-here)))
                   wanted)
                  (dolist (nm found-here)
                    (remhash nm wanted)
                    (setq wanted-count (1- wanted-count)))))))
          (let ((findings nil)
                (elsewhere nil))
            (dolist (m missing)
              (let ((loc (gethash (nth 3 m) where)))
                (if loc
                    (push (cons m loc) elsewhere)
                  (push m findings))))
            (setq findings (nreverse findings))
            (setq elsewhere (nreverse elsewhere))
            (dolist (f findings)
              (princ (format "FAIL %s: ticks `%s', which neither %s nor any other ported Rust file carries (reference %s)\n"
                             (nth 2 f) (nth 3 f) (nth 1 f) (nth 0 f))))
            (dolist (e elsewhere)
              (let ((m (car e))
                    (path (cdr e)))
                (princ (format "info %s: ticks `%s'; %s does not carry it, but %s does (reference %s)\n"
                               (nth 2 m) (nth 3 m) (nth 1 m) path (nth 0 m)))))
            (princ (format "%d ledger(s) bound (a function tick to compare), %d failure(s), %d carried by another file, %d safe-Rust modernized internal helper(s), %d row(s) with no function tick - a unit with no function at all, or one whose body the frozen configuration leaves under a false condition (check-port-lines.py is that class's gate), %d row(s) without a ledger\n"
                           read-count
                           (length findings)
                           (length elsewhere)
                           modernized-count
                           empty-count
                           (length unledgered)))
            (when unledgered
              (princ (concat "  no ledger: " (mapconcat #'identity unledgered ", ") "\n")))
            (when findings
              (kill-emacs 1))))))))

(when (and noninteractive (not (bound-and-true-p fe-ticks-library-only)))
  (fe-ticks-main))

(provide 'check-ledger-ticks)
;;; check-ledger-ticks.el ends here
