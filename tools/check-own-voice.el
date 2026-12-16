;;; check-own-voice.el --- Check repository prose for bare reference names -*- lexical-binding: t; -*-

;;; Commentary:
;; Pure FEmacs `elisp' replacement for `tools/check-own-voice.py'.
;; Verifies ported files only mention the bare reference product name inside
;; copied C comments or explicit quotations/citations, and owned tooling/CI
;; files never name the reference product in prose or printed strings.
;;
;; Usage:
;;   elisp --batch -Q --script tools/check-own-voice.el
;;   elisp --batch -Q --script tools/check-own-voice.el --selftest

;;; Code:

(require 'cl-lib)
(require 'subr-x)

(defconst cov--trees
  '("crates/lisp-vm/src/ported" "crates/femacs-tools"))

(defconst cov--platform-tree "platform")
(defconst cov--platform-suffixes '(".swift" ".kt" ".cc"))

(defconst cov--own-trees '("tools" ".github" "crates/femacs-build"))
(defconst cov--own-suffixes
  '(".py" ".sh" ".c" ".h" ".rs" ".yml" ".yaml" ".toml"))
(defconst cov--own-exempt
  '("tools/check-declarations.py"
    "tools/check-own-voice.el"
    "tools/check-verbatim-declarations.py"))
(defconst cov--c-prose '(".c" ".h" ".rs"))

(defconst cov--first-line-re
  "^// femacs: \\(?:port\\|mirror\\) of \\([^ \t\r\n;]+\\)\\(?: @ \\([^ \t\r\n]+\\)\\.\\|;\\)")
(defconst cov--include-re
  "include![ \t\r\n]*([ \t\r\n]*\"\\([^\"]+\\)\"[ \t\r\n]*)")
(defconst cov--c-include-re
  "^[ \t]*#[ \t]*include[ \t]+\"\\([^\"]+\\)\"")

(defconst cov--bare-product-name "Emacs")
(defconst cov--window 6)

(defun cov--repo-root ()
  "Resolve repository root cleanly."
  (let* ((this-file (or load-file-name
                        (and (boundp 'byte-compile-current-file)
                             byte-compile-current-file)
                        (expand-file-name "tools/check-own-voice.el"
                                          default-directory)))
         (tools-dir (directory-file-name (file-name-directory this-file)))
         (parent (directory-file-name (file-name-directory tools-dir))))
    (if (file-exists-p (expand-file-name "Cargo.toml" parent))
        parent
      (directory-file-name (expand-file-name default-directory)))))

(defun cov--read-text (path)
  "Read UTF-8 text of PATH safely, returning nil on error."
  (condition-case nil
      (with-temp-buffer
        (set-buffer-multibyte nil)
        (insert-file-contents-literally path)
        (decode-coding-region (point-min) (point-max) 'utf-8)
        (set-buffer-multibyte t)
        (buffer-string))
    (error nil)))

(defun cov--normalize (text)
  "Collapse whitespace runs in TEXT to single spaces and trim ends."
  (string-trim (replace-regexp-in-string "[ \t\r\n\f\v]+" " " text t t)))

(defun cov--word-char-p (ch)
  "Return non-nil if CH is an ASCII word character [A-Za-z0-9_]."
  (or (and (>= ch ?A) (<= ch ?Z))
      (and (>= ch ?a) (<= ch ?z))
      (and (>= ch ?0) (<= ch ?9))
      (= ch ?_)))

(defun cov--find-bare-names (text)
  "Return list of (START . END) matches for `(?<!GNU )\\bEmacs\\b' in TEXT."
  (let ((case-fold-search nil)
        (len (length text))
        (needle-len (length cov--bare-product-name))
        (pos 0)
        (out nil))
    (while (and (<= pos len)
                (setq pos (string-search cov--bare-product-name text pos)))
      (let ((end (+ pos needle-len)))
        (when (and (or (= pos 0) (not (cov--word-char-p (aref text (1- pos)))))
                   (or (= end len) (not (cov--word-char-p (aref text end))))
                   (not (and (>= pos 4)
                             (string= (substring text (- pos 4) pos) "GNU "))))
          (push (cons pos end) out))
        (setq pos (1+ pos))))
    (nreverse out)))

(defun cov--split-lines (text)
  "Split TEXT on LF into a list of line strings."
  (split-string text "\n" nil))

(defun cov--reference-of-text (text)
  "Extract declared reference path from the first line of TEXT, or nil."
  (when text
    (let* ((nl (string-search "\n" text))
           (first (if nl (substring text 0 nl) text))
           (case-fold-search nil))
      (when (string-match cov--first-line-re first)
        (match-string 1 first)))))

(defun cov--reference-of (path)
  "Extract declared reference path from PATH's first line, or nil."
  (cov--reference-of-text (cov--read-text path)))

(defun cov--path-relative-to (path root)
  "Return PATH relative to ROOT, or PATH if outside."
  (file-relative-name (file-truename path) (file-truename root)))

(defun cov--under-repo-p (path repo)
  "Return non-nil if PATH resolves inside REPO."
  (let ((root (file-name-as-directory (file-truename repo)))
        (resolved (file-truename path)))
    (string-prefix-p root resolved)))

(defun cov--reference-set (repo ref-root path &optional depth)
  "Return list of reference paths reachable from PATH up to `include!' DEPTH."
  (let ((max-depth (or depth 4))
        (walk (list path))
        (seen (make-hash-table :test 'equal))
        (out nil)
        (case-fold-search nil))
    (while walk
      (let ((p (car walk)))
        (setq walk (cdr walk))
        (unless (gethash p seen)
          (puthash p t seen)
          (let* ((text (cov--read-text p))
                 (ref (cov--reference-of-text text)))
            (when (and ref (not (member ref out)))
              (push ref out)
              (let* ((c-file (expand-file-name ref ref-root))
                     (c-text (and (file-exists-p c-file) (cov--read-text c-file))))
                (when c-text
                  (let ((pos 0))
                    (while (string-match cov--c-include-re c-text pos)
                      (setq pos (match-end 0))
                      (let ((name (match-string 1 c-text))
                            (matched nil))
                        (dolist (cand (list (concat "src/" name)
                                            (concat "lib/" name)
                                            name))
                          (when (and (not matched)
                                     (file-exists-p (expand-file-name cand ref-root)))
                            (setq matched cand)))
                        (when (and matched (not (member matched out)))
                          (push matched out))))))))
            (when (and text (> max-depth 0))
              (let ((dir (file-name-directory p))
                    (pos 0))
                (while (string-match cov--include-re text pos)
                  (setq pos (match-end 0))
                  (let ((q (expand-file-name (match-string 1 text) dir)))
                    (when (and (file-exists-p q) (cov--under-repo-p q repo))
                      (push q walk))))))))))
    (nreverse out)))

(defun cov--make-ref-cache ()
  "Create bounded cache mapping reference relative path -> normalized text."
  (cons 64 (make-hash-table :test 'equal)))

(defun cov--ref-blob (cache ref-root ref)
  "Return normalized contents of REF under REF-ROOT, cached in CACHE."
  (let ((limit (car cache))
        (tbl (cdr cache)))
    (when (>= (hash-table-count tbl) limit)
      (clrhash tbl))
    (or (gethash ref tbl)
        (let* ((p (expand-file-name ref ref-root))
               (text (if (file-exists-p p)
                         (cov--normalize (or (cov--read-text p) ""))
                       "")))
          (puthash ref text tbl)
          text))))

(defun cov--ref-carries-p (cache ref-root refs piece)
  "Return non-nil if PIECE (or a 6-word window of it) appears in REFS."
  (when (not (string-empty-p piece))
    (let ((words (split-string piece " " t)))
      (if (< (length words) cov--window)
          (cl-some (lambda (r)
                     (string-search piece (cov--ref-blob cache ref-root r)))
                   refs)
        (let ((blobs (mapcar (lambda (r) (cov--ref-blob cache ref-root r)) refs))
              (found nil)
              (tail words)
              (rem (length words)))
          (while (and (not found) (>= rem cov--window))
            (let* ((w0 (car tail))
                   (w1 (cadr tail))
                   (w2 (nth 2 tail))
                   (w3 (nth 3 tail))
                   (w4 (nth 4 tail))
                   (w5 (nth 5 tail))
                   (win (concat w0 " " w1 " " w2 " " w3 " " w4 " " w5)))
              (when (cl-some (lambda (b) (string-search win b)) blobs)
                (setq found t)))
            (setq tail (cdr tail))
            (setq rem (1- rem)))
          found)))))

(defun cov--strip-strings (line)
  "Replace double-quoted string literals in LINE with equal-length NUL bytes."
  (if (not (string-search "\"" line))
      line
    (let ((len (length line))
          (i 0)
          (chunks nil)
          (last 0))
      (while (< i len)
        (if (= (aref line i) ?\")
            (let ((j (1+ i))
                  (closed nil))
              (while (and (< j len) (not closed))
                (let ((c (aref line j)))
                  (cond
                   ((= c ?\\) (setq j (+ j 2)))
                   ((= c ?\") (setq closed t) (setq j (1+ j)))
                   (t (setq j (1+ j))))))
              (if closed
                  (progn
                    (when (> i last)
                      (push (substring line last i) chunks))
                    (push (make-string (- j i) 0) chunks)
                    (setq i j)
                    (setq last j))
                (setq i (1+ i))))
          (setq i (1+ i))))
      (if (null chunks)
          line
        (when (< last len)
          (push (substring line last len) chunks))
        (apply #'concat (nreverse chunks))))))

(defun cov--comment-pieces (lines)
  "Return list of (LINE-NUM START END TEXT) comment pieces across LINES."
  (let ((out nil)
        (in-block nil)
        (number 0))
    (dolist (line lines)
      (setq number (1+ number))
      (let* ((stripped (cov--strip-strings line))
             (len (length stripped))
             (pos 0))
        (while (< pos len)
          (if in-block
              (let ((end (string-search "*/" stripped pos)))
                (if (null end)
                    (progn
                      (push (list number pos (length line) (substring line pos)) out)
                      (setq pos len))
                  (push (list number pos (+ end 2) (substring line pos (+ end 2))) out)
                  (setq in-block nil)
                  (setq pos (+ end 2))))
            (let ((line-c (string-search "//" stripped pos))
                  (block-c (string-search "/*" stripped pos)))
              (cond
               ((and (null line-c) (null block-c))
                (setq pos len))
               ((and line-c (or (null block-c) (< line-c block-c)))
                (push (list number line-c (length line) (substring line line-c)) out)
                (setq pos len))
               (t
                (let ((end (string-search "*/" stripped block-c)))
                  (if (null end)
                      (progn
                        (push (list number block-c (length line) (substring line block-c)) out)
                        (setq in-block t)
                        (setq pos len))
                    (push (list number block-c (+ end 2) (substring line block-c (+ end 2))) out)
                    (setq pos (+ end 2)))))))))))
    (nreverse out)))

(defun cov--comment-blocks (lines)
  "Group `cov--comment-pieces' into contiguous line blocks."
  (let ((blocks nil)
        (current nil))
    (dolist (piece (cov--comment-pieces lines))
      (if (and current (<= (- (car piece) (caar current)) 1))
          (push piece current)
        (when current
          (push (nreverse current) blocks))
        (setq current (list piece))))
    (when current
      (push (nreverse current) blocks))
    (nreverse blocks)))

(defun cov--quoted-mask (text state quotes)
  "Return bool vector marking characters inside backtick or quote citations.
STATE is a 1-element list holding the open delimiter character or nil.
When QUOTES is non-nil, `\"' toggles citations in addition to `` ` ''."
  (let* ((use-quotes quotes)
         (len (length text))
         (mask (make-bool-vector len nil))
         (marker (car state))
         (i 0))
    (while (< i len)
      (let ((ch (aref text i))
            (escaped (and (> i 0) (= (aref text (1- i)) ?\\))))
        (cond
         (marker
          (aset mask i t)
          (when (and (= ch marker) (not escaped))
            (setq marker nil)))
         ((and (or (= ch ?`) (and use-quotes (= ch ?\")))
               (not escaped))
          (setq marker ch))))
      (setq i (1+ i)))
    (setcar state marker)
    mask))

(defun cov--comment-text (piece)
  "Strip comment markers and normalize prose of PIECE."
  (let* ((case-fold-search nil)
         (body (replace-regexp-in-string "^\\(//+\\|/\\*+\\|\\*+\\)[ \t\r\n]?" "" piece t t))
         (end (length body)))
    (while (and (> end 0)
                (memq (aref body (1- end)) '(?* ?/ ?\n)))
      (setq end (1- end)))
    (cov--normalize (substring body 0 end))))

(defun cov--scan-text (repo ref-root path text cache)
  "Scan ported file PATH (TEXT loaded); return findings alist (LINE . SNIPPET)."
  (if (not (let ((case-fold-search nil))
             (string-search cov--bare-product-name text)))
      nil
    (let* ((lines (cov--split-lines text))
           (line-vec (vconcat lines))
           (refs (cov--reference-set repo ref-root path))
           (findings nil))
      (dolist (block (cov--comment-blocks lines))
        (let ((state (list nil)))
          (dolist (piece block)
            (let* ((number (nth 0 piece))
                   (ptext (nth 3 piece))
                   (mask (cov--quoted-mask ptext state t)))
              (dolist (m (cov--find-bare-names ptext))
                (let ((mstart (car m)))
                  (unless (or (aref mask mstart)
                              (cov--ref-carries-p cache ref-root refs
                                                  (cov--comment-text ptext)))
                    (let ((norm (cov--normalize (aref line-vec (1- number)))))
                      (push (cons number
                                  (if (> (length norm) 180)
                                      (substring norm 0 180)
                                    norm))
                            findings)))))))))
      (nreverse findings))))

(defun cov--scan-file (repo ref-root path cache)
  "Scan ported file PATH for own-voice bare-name occurrences."
  (cov--scan-text repo ref-root path (or (cov--read-text path) "") cache))

(defun cov--count-ported-text (repo ref-root path text cache)
  "Return (COUNTS . FINDINGS) for ported file PATH loaded as TEXT.
COUNTS is (READ QUOTED OWN)."
  (if (not (let ((case-fold-search nil))
             (string-search cov--bare-product-name text)))
      (cons (list 0 0 0) nil)
    (let* ((lines (cov--split-lines text))
           (line-vec (vconcat lines))
           (refs (cov--reference-set repo ref-root path))
           (read 0)
           (quoted 0)
           (own 0)
           (findings nil))
      (dolist (block (cov--comment-blocks lines))
        (let ((state (list nil)))
          (dolist (piece block)
            (let* ((number (nth 0 piece))
                   (ptext (nth 3 piece))
                   (mask (cov--quoted-mask ptext state t)))
              (dolist (m (cov--find-bare-names ptext))
                (setq read (1+ read))
                (cond
                 ((aref mask (car m))
                  (setq quoted (1+ quoted)))
                 ((cov--ref-carries-p cache ref-root refs (cov--comment-text ptext))
                  nil)
                 (t
                  (setq own (1+ own))
                  (let ((norm (cov--normalize (aref line-vec (1- number)))))
                    (push (cons number
                                (if (> (length norm) 180)
                                    (substring norm 0 180)
                                  norm))
                          findings)))))))))
      (cons (list read quoted own) (nreverse findings)))))

(defun cov--prose-pieces (lines suffix)
  "Extract `(LINE START END TEXT QUOTES-ARE-CITATIONS)' pieces across LINES."
  (let ((out nil)
        (number 0))
    (if (member suffix cov--c-prose)
        (let ((in-block nil)
              (in-string nil))
          (dolist (line lines)
            (setq number (1+ number))
            (let ((len (length line))
                  (index 0))
              (while (< index len)
                (cond
                 (in-string
                  (let ((end index)
                        (closed nil))
                    (while (and (< end len) (not closed))
                      (let ((c (aref line end)))
                        (cond
                         ((= c ?\\) (setq end (+ end 2)))
                         ((= c ?\") (setq closed t))
                         (t (setq end (1+ end))))))
                    (let ((stop (min (1+ end) len)))
                      (push (list number index stop (substring line index stop) nil) out)
                      (when (< end len)
                        (setq in-string nil))
                      (setq index stop))))
                 (in-block
                  (let* ((end (string-search "*/" line index))
                         (stop (if end (+ end 2) len)))
                    (push (list number index stop (substring line index stop) t) out)
                    (when end
                      (setq in-block nil))
                    (setq index stop)))
                 (t
                  (let ((lc (string-search "//" line index))
                        (bc (string-search "/*" line index))
                        (qt (string-search "\"" line index))
                        (first nil))
                    (dolist (cand (list lc bc qt))
                      (when (and cand (or (null first) (< cand first)))
                        (setq first cand)))
                    (cond
                     ((null first)
                      (setq index len))
                     ((eql first qt)
                      (setq in-string t)
                      (setq index (1+ first)))
                     ((eql first lc)
                      (push (list number first len (substring line first) t) out)
                      (setq index len))
                     (t
                      (let ((end (string-search "*/" line first)))
                        (if (null end)
                            (progn
                              (push (list number first len (substring line first) t) out)
                              (setq in-block t)
                              (setq index len))
                          (push (list number first (+ end 2) (substring line first (+ end 2)) t) out)
                          (setq index (+ end 2)))))))))
              )))
          (sort (nreverse out)
                (lambda (a b)
                  (or (< (nth 0 a) (nth 0 b))
                      (and (= (nth 0 a) (nth 0 b))
                           (< (nth 1 a) (nth 1 b)))))))
      (let ((triple nil))
        (dolist (line lines)
          (setq number (1+ number))
          (let ((len (length line))
                (index 0))
            (while (< index len)
              (if triple
                  (let* ((end (string-search triple line index))
                         (stop (if end (+ end (length triple)) len)))
                    (push (list number index stop (substring line index stop) nil) out)
                    (when end
                      (setq triple nil))
                    (setq index stop))
                (let ((ch (aref line index)))
                  (cond
                   ((= ch ?#)
                    (push (list number index len (substring line index) t) out)
                    (setq index len))
                   ((or (= ch ?') (= ch ?\"))
                    (let ((tstr (make-string 3 ch)))
                      (if (and (<= (+ index 3) len)
                               (string= (substring line index (+ index 3)) tstr))
                          (progn
                            (setq triple tstr)
                            (setq index (+ index 3)))
                        (let ((end (1+ index))
                              (closed nil))
                          (while (and (< end len) (not closed))
                            (let ((c (aref line end)))
                              (cond
                               ((= c ?\\) (setq end (+ end 2)))
                               ((= c ch) (setq closed t))
                               (t (setq end (1+ end))))))
                          (let ((stop (min (1+ end) len)))
                            (push (list number index stop (substring line index stop) nil) out)
                            (setq index stop))))))
                   (t
                    (setq index (1+ index)))))))))
        (nreverse out)))))

(defun cov--prose-blocks (pieces)
  "Group `cov--prose-pieces' into adjacent blocks sharing quotation mode."
  (let ((blocks nil)
        (current nil))
    (dolist (piece pieces)
      (if (and current
               (<= (- (nth 0 piece) (nth 0 (car current))) 1)
               (eq (nth 4 piece) (nth 4 (car current))))
          (push piece current)
        (when current
          (push (nreverse current) blocks))
        (setq current (list piece))))
    (when current
      (push (nreverse current) blocks))
    (nreverse blocks)))

(defun cov--file-suffix (path)
  "Return extension starting with `.' for PATH, or empty string."
  (let ((ext (file-name-extension path t)))
    (or ext "")))

(defun cov--read-own-text (text suffix)
  "Scan owned tool TEXT with SUFFIX; return ((READ QUOTED OWN) . FINDINGS)."
  (if (not (let ((case-fold-search nil))
             (string-search cov--bare-product-name text)))
      (cons (list 0 0 0) nil)
    (let* ((lines (cov--split-lines text))
           (line-vec (vconcat lines))
           (read 0)
           (quoted 0)
           (own 0)
           (findings nil))
      (dolist (block (cov--prose-blocks (cov--prose-pieces lines suffix)))
        (let ((state (list nil)))
          (dolist (piece block)
            (let* ((number (nth 0 piece))
                   (ptext (nth 3 piece))
                   (quotes (nth 4 piece))
                   (mask (cov--quoted-mask ptext state (if quotes t nil))))
              (dolist (m (cov--find-bare-names ptext))
                (setq read (1+ read))
                (if (aref mask (car m))
                    (setq quoted (1+ quoted))
                  (setq own (1+ own))
                  (let ((norm (cov--normalize (aref line-vec (1- number)))))
                    (push (cons number
                                (if (> (length norm) 180)
                                    (substring norm 0 180)
                                  norm))
                          findings))))))))
      (cons (list read quoted own) (nreverse findings)))))

(defun cov--read-own (path)
  "Scan owned file PATH; return ((READ QUOTED OWN) . FINDINGS)."
  (cov--read-own-text (or (cov--read-text path) "") (cov--file-suffix path)))

(defun cov--walk-regular-files (dir)
  "Return sorted list of regular files recursively under DIR."
  (if (not (file-directory-p dir))
      nil
    (let ((all (directory-files-recursively dir "" nil))
          (out nil))
      (dolist (p all)
        (when (and (file-regular-p p) (not (file-directory-p p)))
          (push p out)))
      (sort out #'string<))))

(defun cov--path-has-component-p (rel comp)
  "Return non-nil if relative path REL contains directory component COMP."
  (member comp (split-string rel "/" t)))

(defun cov--files (repo)
  "Return list of ported files under REPO in canonical Python order."
  (let ((out nil))
    (dolist (tree cov--trees)
      (let ((matches nil))
        (dolist (p (cov--walk-regular-files (expand-file-name tree repo)))
          (when (string-suffix-p ".rs" p)
            (push p matches)))
        (dolist (p (sort matches #'string<))
          (push p out))))
    (dolist (suffix cov--platform-suffixes)
      (let ((matches nil))
        (dolist (p (cov--walk-regular-files (expand-file-name cov--platform-tree repo)))
          (when (string-suffix-p suffix p)
            (push p matches)))
        (dolist (p (sort matches #'string<))
          (push p out))))
    (nreverse out)))

(defun cov--own-files (repo)
  "Return sorted list of owned tooling/CI files under REPO."
  (let ((seen (make-hash-table :test 'equal))
        (out nil))
    (dolist (tree cov--own-trees)
      (let ((dir (expand-file-name tree repo)))
        (dolist (p (cov--walk-regular-files dir))
          (let ((rel (file-relative-name p repo)))
            (when (and (not (cov--path-has-component-p rel "target"))
                       (member (cov--file-suffix p) cov--own-suffixes)
                       (not (gethash p seen)))
              (puthash p t seen)
              (push p out))))))
    (sort out #'string<)))

(defun cov--unscanned-own (repo)
  "Return sorted list of repo-relative owned paths with unscanned suffixes."
  (let ((out nil))
    (dolist (tree cov--own-trees)
      (let ((dir (expand-file-name tree repo)))
        (dolist (p (cov--walk-regular-files dir))
          (let ((rel (file-relative-name p repo)))
            (when (and (not (cov--path-has-component-p rel "target"))
                       (not (member (cov--file-suffix p) cov--own-suffixes)))
              (push rel out))))))
    (sort out #'string<)))

(defun cov--run-check (repo ref-root walked own-walked left cache)
  "Execute scan across WALKED and OWN-WALKED, returning exit status."
  (let ((read 0)
        (quoted 0)
        (own 0)
        (failures 0)
        (no-reference 0))
    (dolist (path walked)
      (let* ((rel (file-relative-name path repo))
             (text (or (cov--read-text path) ""))
             (res (cov--count-ported-text repo ref-root path text cache))
             (counts (car res))
             (hits (cdr res)))
        (when (null (cov--reference-of-text text))
          (setq no-reference (1+ no-reference)))
        (setq read (+ read (nth 0 counts)))
        (setq quoted (+ quoted (nth 1 counts)))
        (setq own (+ own (nth 2 counts)))
        (dolist (hit hits)
          (princ (format "FAIL %s:%d: this repository's own comment names the reference `%s' - call it C or the reference\n"
                         rel (car hit) cov--bare-product-name))
          (setq failures (1+ failures)))))
    (princ (format "read %d bare-name occurrence(s) in ported comment(s): %d copied from the reference, %d inside a citation, %d this repository's own voice; %d file(s) walked, %d with no reference declaration on the file's own first line (read against an empty reference set, so their comment prose is this repository's)\n"
                   read (- read quoted own) quoted own (length walked) no-reference))
    (let ((own-read 0)
          (own-quoted 0)
          (own-voice 0)
          (exempt 0))
      (dolist (path own-walked)
        (let ((rel (file-relative-name path repo)))
          (if (member rel cov--own-exempt)
              (setq exempt (1+ exempt))
            (let* ((res (cov--read-own path))
                   (counts (car res))
                   (findings (cdr res)))
              (setq own-read (+ own-read (nth 0 counts)))
              (setq own-quoted (+ own-quoted (nth 1 counts)))
              (setq own-voice (+ own-voice (nth 2 counts)))
              (dolist (hit findings)
                (princ (format "FAIL %s:%d: this repository's own tool names the reference `%s' - call it C or the reference\n"
                               rel (car hit) cov--bare-product-name))
                (setq failures (1+ failures)))))))
      (princ (format "read %d bare-name occurrence(s) in this repository's own tool, probe and CI prose: %d inside a citation, %d this repository's own voice; %d file(s) walked, %d exempt by name (the rule's own notation: %s)\n"
                     own-read own-quoted own-voice (length own-walked) exempt
                     (mapconcat #'identity cov--own-exempt ", "))))
    (princ (format "walked past %d file(s) of an unscanned kind: %s\n"
                   (length left)
                   (if left (mapconcat #'identity left ", ") "none")))
    (princ (format "%d failure(s)\n" failures))
    (if (= failures 0) 0 1)))

(defun cov--selftest ()
  "Run the 20 self-test cases mirroring `tools/check-own-voice.py --selftest'."
  (let ((cases 0)
        (failed 0))
    (cl-labels
        ((write-f (path text)
                  (make-directory (file-name-directory path) t)
                  (with-temp-file path (insert text)))
         (with-tmp-repo
          (fn)
          (let ((tmp (make-temp-file "cov-test-" t)))
            (unwind-protect
                (funcall fn tmp)
              (delete-directory tmp t))))
         (check
          (label body expected)
          (setq cases (1+ cases))
          (with-tmp-repo
           (lambda (root)
             (write-f (expand-file-name "emacs/src/demo.c" root)
                      "/* Demo does a thing.\n   Demo may also do another thing.  */\n")
             (let ((target (expand-file-name "src/demo.rs" root)))
               (write-f target
                        (format "// femacs: port of src/demo.c @ deadbeef.\n%s\n" body))
               (let ((hits (cov--scan-file root (expand-file-name "emacs" root)
                                           target (cov--make-ref-cache))))
                 (if (/= (length hits) expected)
                     (progn
                       (setq failed (1+ failed))
                       (princ (format "FAIL selftest %s: %d finding(s), expected %d\n"
                                      label (length hits) expected)))
                   (princ (format "ok   selftest %s\n" label))))))))
         (check-pair
          (label header body expected)
          (setq cases (1+ cases))
          (with-tmp-repo
           (lambda (root)
             (write-f (expand-file-name "emacs/src/demo.c" root)
                      "/* Demo does a thing.\n   Demo may also do another thing.  */\n")
             (let ((target (expand-file-name "src/demo.rs" root)))
               (write-f target (format "%s\n%s\n" header body))
               (let ((hits (cov--scan-file root (expand-file-name "emacs" root)
                                           target (cov--make-ref-cache))))
                 (if (/= (length hits) expected)
                     (progn
                       (setq failed (1+ failed))
                       (princ (format "FAIL selftest %s: %d finding(s), expected %d\n"
                                      label (length hits) expected)))
                   (princ (format "ok   selftest %s\n" label))))))))
         (check-own
          (label name body expected)
          (setq cases (1+ cases))
          (with-tmp-repo
           (lambda (root)
             (let ((target (expand-file-name (concat "tools/" name) root)))
               (write-f target body)
               (let ((found (cdr (cov--read-own target))))
                 (if (/= (length found) expected)
                     (progn
                       (setq failed (1+ failed))
                       (princ (format "FAIL selftest %s: %d finding(s), expected %d\n"
                                      label (length found) expected)))
                   (princ (format "ok   selftest %s\n" label))))))))
         (check-reporting
          (label snippet &optional ported)
          (setq cases (1+ cases))
          (with-tmp-repo
           (lambda (root)
             (let* ((rel (if ported "src/demo.rs" "tools/demo.py"))
                    (target (expand-file-name rel root))
                    (status nil)
                    (text nil))
               (write-f target (format "// %s\n" cov--bare-product-name))
               (cl-letf (((symbol-function 'cov--count-ported-text)
                          (lambda (&rest _) (cons '(1 0 1) (list (cons 1 snippet)))))
                         ((symbol-function 'cov--read-own)
                          (lambda (&rest _) (cons '(1 0 1) (list (cons 1 snippet))))))
                 (setq text
                       (with-output-to-string
                         (setq status
                               (cov--run-check root
                                               (expand-file-name "emacs" root)
                                               (if ported (list target) nil)
                                               (if ported nil (list target))
                                               nil
                                               (cov--make-ref-cache))))))
               (if (or (cov--find-bare-names snippet)
                       (/= status 1)
                       (not (string-search (format "FAIL %s:1:" rel) text))
                       (not (string-search (format "`%s'" cov--bare-product-name) text))
                       (not (string-suffix-p "1 failure(s)\n" text)))
                   (progn
                     (setq failed (1+ failed))
                     (princ (format "FAIL selftest %s: reporting lost or re-parsed a finding\n"
                                    label)))
                 (princ (format "ok   selftest %s\n" label))))))))
      (check "C's own comment, copied" "/* Demo does a thing.  */" 0)
      (check "a citation in backticks" "// C 3: `the Emacs program` is the name it prints" 0)
      (check "a citation in quotes" "// C 3: \"the Emacs program\" is the name it prints" 0)
      (check "a citation a hard wrap leaves open"
             "// C 3: \"the name this program prints is\n// Emacs itself, as C spells it\" stays" 0)
      (check "this repository's own voice" "// the two Emacs headers this slice names" 1)
      (check "our own voice even next to a citation"
             "// `x` is ours but the Emacs names below are not" 1)

      (setq cases (1+ cases))
      (with-tmp-repo
       (lambda (root)
         (dolist (pair '(("platform/macos" . "demo.swift")
                         ("platform/android/kotlin" . "Demo.kt")
                         ("platform/linux" . "demo.cc")
                         ("crates/lisp-vm/src/ported/src" . "demo.rs")
                         ("platform/macos" . "demo.m")))
           (write-f (expand-file-name (concat (car pair) "/" (cdr pair)) root) "// x\n"))
         (let ((walked (sort (mapcar #'file-name-nondirectory (cov--files root)) #'string<)))
           (if (not (equal walked '("Demo.kt" "demo.cc" "demo.rs" "demo.swift")))
               (progn
                 (setq failed (1+ failed))
                 (princ (format "FAIL selftest the walk binds the platform suffixes: %S\n" walked)))
             (princ "ok   selftest the walk binds the platform suffixes\n")))))

      (check-pair "a first line that names a reference and carries on"
                  "// femacs: port of src/demo.c @ deadbeef.  The file is a demo."
                  "/* Demo does a thing.  */" 0)
      (check-pair "a first line that names a reference and rebases to stable"
                  "// femacs: port of src/demo.c; P430 rebases behavior to stable a360712c."
                  "/* Demo does a thing.  */" 0)
      (check-pair "no reference declared: C's comment is not C's here"
                  "/* Demo does a thing.  */"
                  "// the Emacs program's own note" 1)

      (check-own "a hash comment in our own tool" "demo.py"
                 "# C 1: Emacs's K&R style is what this reads\n" 1)
      (check-own "a docstring is prose here" "demo.py"
                 "\"\"\"The macros Emacs defines here.\n\"\"\"\n" 1)
      (check-own "a message the tool prints" "demo.py"
                 "print(f\"error: {ref} does not look like an Emacs checkout\")\n" 1)
      (check-own "a citation in our own tool's prose" "demo.py"
                 "# C 1: `Emacs` is what C calls itself\n" 0)
      (check-own "our own C probe's comment" "demo.c"
                 "/* probe of doprnt.c; not about the Emacs mirrors.  */\n" 1)
      (check-own "a multi-line string is one message" "demo.rs"
                 "    eprintln!(\"needs Emacs configured, \\\n                 built\");\n" 1)

      (check-reporting "a tool finding beyond the clipped prefix" (make-string 180 ?x))
      (check-reporting "normalized context is not a second detector"
                       (cov--normalize (concat "GNU   " cov--bare-product-name)))
      (check-reporting "a ported finding beyond the clipped prefix" (make-string 180 ?x) t)

      (setq cases (1+ cases))
      (with-tmp-repo
       (lambda (root)
         (dolist (pair '(("tools" . "demo.py")
                         ("tools" . "demo.sh")
                         ("tools" . "demo.txt")
                         ("tools/probes/miri" . "Cargo.lock")
                         ("crates/femacs-build/src" . "main.rs")))
           (write-f (expand-file-name (concat (car pair) "/" (cdr pair)) root) "# x\n"))
         (let ((walked (sort (mapcar #'file-name-nondirectory (cov--own-files root)) #'string<))
               (left (sort (cov--unscanned-own root) #'string<)))
           (if (or (not (equal walked '("demo.py" "demo.sh" "main.rs")))
                   (not (equal left '("tools/demo.txt" "tools/probes/miri/Cargo.lock"))))
               (progn
                 (setq failed (1+ failed))
                 (princ (format "FAIL selftest the walk binds the tool suffixes: %S / %S\n"
                                walked left)))
             (princ "ok   selftest the walk binds the tool suffixes\n")))))

      (princ (format "%d case(s), %d failure(s)\n" cases failed))
      (if (= failed 0) 0 1))))

(defun cov--main (argv)
  "CLI entrypoint for check-own-voice with ARGV."
  (cond
   ((equal argv '("--selftest"))
    (cov--selftest))
   ((null argv)
    (let* ((repo (cov--repo-root))
           (ref-root (expand-file-name "emacs" repo))
           (walked (cov--files repo))
           (own-walked (cov--own-files repo))
           (left (cov--unscanned-own repo))
           (cache (cov--make-ref-cache)))
      (cov--run-check repo ref-root walked own-walked left cache)))
   (t
    (message "usage: elisp --batch -Q --script tools/check-own-voice.el [--selftest]")
    2)))

(when (and noninteractive (not (bound-and-true-p cov--no-cli)))
  (let ((args command-line-args-left))
    (setq command-line-args-left nil)
    (kill-emacs (cov--main args))))

;;; check-own-voice.el ends here
