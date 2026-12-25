;;; bootstrap-resources.el --- Generate owned resources without reference checkout -*- lexical-binding: t; -*-

;;; Commentary:
;; Pure Elisp replacement for tools/bootstrap-resources.py and tools/gen-program-products.py.

;;; Code:

(require 'cl-lib)
(require 'std/archive)
(require 'std/fs)
(require 'std/json)
(require 'std/path)
(require 'std/proc)
(eval-and-compile
  (let ((this (or load-file-name (bound-and-true-p byte-compile-current-file))))
    (when this
      (add-to-list 'load-path (directory-file-name (file-name-directory (expand-file-name this)))))))
(require 'version-resources)
(require 'module-api)
(require 'library-corrections)
(require 'gen-doc)

(defconst bootstrap-resources--families
  '("all" "base" "charsets" "subdirs" "versions" "unicode" "leim"
    "grammars" "indexes" "bytecode" "doc" "ja-dic" "module-api" "library-corrections"))

(defconst bootstrap-resources--program-products
  '(("bovine" "admin/grammars/c.by" "lisp/cedet/semantic/bovine/c-by.el")
    ("bovine" "admin/grammars/make.by" "lisp/cedet/semantic/bovine/make-by.el")
    ("bovine" "admin/grammars/scheme.by" "lisp/cedet/semantic/bovine/scm-by.el")
    ("wisent" "admin/grammars/grammar.wy" "lisp/cedet/semantic/grammar-wy.el")
    ("wisent" "admin/grammars/java-tags.wy" "lisp/cedet/semantic/wisent/javat-wy.el")
    ("wisent" "admin/grammars/js.wy" "lisp/cedet/semantic/wisent/js-wy.el")
    ("wisent" "admin/grammars/python.wy" "lisp/cedet/semantic/wisent/python-wy.el")
    ("wisent" "admin/grammars/srecode-template.wy" "lisp/cedet/srecode/srt-wy.el")
    ("pinyin" "leim/MISC-DIC/pinyin.map" "lisp/language/pinyin.el")))

(defun bootstrap-resources--die (msg &rest args)
  "Print MSG formatted with ARGS to stderr and exit non-zero."
  (princ (concat (apply #'format msg args) "\n") #'external-debugging-output)
  (kill-emacs 1))

(defun bootstrap-resources--env (repo &optional gawk)
  "Build sanitized subprocess environment table for REPO."
  (let ((env (make-hash-table :test 'equal)))
    (dolist (entry process-environment)
      (when (string-match "\\`\\([^=]+\\)=\\(.*\\)\\'" entry)
        (puthash (match-string 1 entry) (match-string 2 entry) env)))
    (puthash "EMACSLOADPATH" (std-path-join (list repo "lisp")) env)
    (puthash "EMACSDATA" (std-path-join (list repo "etc")) env)
    (puthash "EMACSDOC" (std-path-join (list repo "etc")) env)
    (puthash "LC_ALL" "C" env)
    (puthash "AWK" (or gawk "gawk") env)
    env))

(defun bootstrap-resources--exec (repo log-dir seq-ref prog args &optional cwd output-rel stdin-bytes)
  "Run PROG with ARGS in REPO writing log and optional OUTPUT-REL."
  (let* ((seq (1+ (car seq-ref)))
         (_ (setcar seq-ref seq))
         (started (float-time))
         (env (bootstrap-resources--env repo))
         (opts (let ((o (list (list "cwd" (or cwd repo))
                              (list "env" env))))
                 (if stdin-bytes (cons (list "stdin" stdin-bytes) o) o)))
         (res (std-proc-run prog args opts))
         (code (or (gethash "code" res) 127))
         (out-str (or (gethash "stdout" res) ""))
         (err-str (or (gethash "stderr" res) ""))
         (log-file (std-path-join (list log-dir (format "%04d-%s.log" seq (file-name-nondirectory prog))))))
    (if output-rel
        (let ((dest (std-path-join (list repo output-rel))))
          (std-fs-mkdir-p (directory-file-name (file-name-directory dest)))
          (std-fs-write-bytes dest out-str t)
          (std-fs-write-string log-file err-str t))
      (std-fs-write-string log-file (concat out-str err-str) t))
    (princ (format "%d: %s %.2fs exit=%d\n" seq (file-name-nondirectory prog)
                   (- (float-time) started) code))
    (when (/= code 0)
      (let* ((txt (std-fs-read-string log-file))
             (tail (if (> (length txt) 5000) (substring txt (- (length txt) 5000)) txt)))
        (princ (concat tail "\n") #'external-debugging-output))
      (error "Generator failed; see %s" (file-relative-name log-file repo)))
    out-str))

(defun bootstrap-resources--lisp (repo log-dir seq-ref program args &optional cwd prefer-newer)
  "Invoke owned Emacs PROGRAM with ARGS under REPO."
  (unless (and program (file-regular-p program))
    (error "Build the owned program first; pass --program PATH"))
  (let ((filtered nil)
        (pn (if (null prefer-newer) "nil" "t")))
    (dolist (a args)
      (unless (member a '("-batch" "--batch" "--no-site-file" "--no-site-lisp"))
        (push a filtered)))
    (bootstrap-resources--exec
     repo log-dir seq-ref program
     (append (list "-Q" "--batch" "--no-site-file" "--no-site-lisp"
                   "--eval" (format "(setq load-prefer-newer %s)" pn))
             (nreverse filtered))
     (or cwd repo))))

(defun bootstrap-resources--tokenize-shell (line)
  "Tokenize charset shell command LINE keeping quotes and operators."
  (let ((n (length line))
        (i 0)
        (tokens nil))
    (while (< i n)
      (let ((c (aref line i)))
        (cond
         ((or (= c ?\s) (= c ?\t) (= c ?\n))
          (setq i (1+ i)))
         ((and (= c ?&) (< (1+ i) n) (= (aref line (1+ i)) ?&))
          (push '(op . "&&") tokens) (setq i (+ i 2)))
         ((memq c '(?\( ?\) ?| ?< ?>))
          (push (cons 'op (char-to-string c)) tokens) (setq i (1+ i)))
         (t
          (let ((buf nil)
                (done nil))
            (while (and (< i n) (not done))
              (let ((ch (aref line i)))
                (cond
                 ((or (= ch ?\s) (= ch ?\t) (= ch ?\n)
                      (memq ch '(?\( ?\) ?| ?< ?> ?&)))
                  (setq done t))
                 ((= ch ?')
                  (setq i (1+ i))
                  (while (and (< i n) (/= (aref line i) ?'))
                    (push (char-to-string (aref line i)) buf)
                    (setq i (1+ i)))
                  (setq i (1+ i)))
                 ((= ch ?\")
                  (setq i (1+ i))
                  (while (and (< i n) (/= (aref line i) ?\"))
                    (when (and (= (aref line i) ?\\) (< (1+ i) n))
                      (setq i (1+ i)))
                    (push (char-to-string (aref line i)) buf)
                    (setq i (1+ i)))
                  (setq i (1+ i)))
                 (t
                  (push (char-to-string ch) buf)
                  (setq i (1+ i))))))
            (push (cons 'word (apply #'concat (nreverse buf))) tokens))))))
    (nreverse tokens)))

(defun bootstrap-resources--pipe-run (repo env prog args stdin-bytes)
  "Run pipeline step PROG ARGS with STDIN-BYTES under REPO using ENV."
  (if (not stdin-bytes)
      (let* ((res (std-proc-run prog args (list (list "cwd" repo) (list "env" env))))
             (code (or (gethash "code" res) 127)))
        (when (/= code 0)
          (error "Charset step %s failed (%d): %s" prog code (or (gethash "stderr" res) "")))
        (or (gethash "stdout" res) ""))
    (let ((in-tmp (make-temp-file "fe-pipe-in-"))
          (err-tmp (make-temp-file "fe-pipe-err-"))
          (proc-env (let ((items nil))
                      (maphash (lambda (k v) (push (concat k "=" v) items)) env)
                      (nreverse items))))
      (unwind-protect
          (progn
            (std-fs-write-bytes in-tmp stdin-bytes t)
            (with-temp-buffer
              (set-buffer-multibyte nil)
              (let ((default-directory (file-name-as-directory repo))
                    (process-environment proc-env)
                    (coding-system-for-read 'no-conversion)
                    (coding-system-for-write 'no-conversion))
                (let ((code (apply #'call-process prog in-tmp (list t err-tmp) nil args)))
                  (unless (eql code 0)
                    (error "Charset step %s failed (%s): %s"
                           prog code
                           (if (file-exists-p err-tmp) (std-fs-read-string err-tmp) "")))
                  (buffer-string)))))
        (ignore-errors (delete-file in-tmp))
        (ignore-errors (delete-file err-tmp))))))

(defun bootstrap-resources--run-mapconv (repo env src-rel sed-pat fmt awk-rel)
  "Execute admin/charsets/mapconv transform directly in Elisp + sed/sort/gawk."
  (let* ((base (file-name-nondirectory src-rel))
         (file-note (concat "admin/charsets/mapfiles/" base))
         (stem (if (string-suffix-p ".gz" base) (substring base 0 -3) base))
         (source nil))
    (cond
     ((string-prefix-p "GLIBC" fmt)
      (setq file-note (concat stem " in localedata/charmaps of glibc")))
     ((equal fmt "CZYBORRA")
      (setq source (format "https://czyborra.com/charsets/%s.gz" stem)))
     ((equal fmt "IANA")
      (setq source (format "https://www.iana.org/assignments/charset-reg/%s" stem)))
     ((equal fmt "UNICODE")
      (setq source (format "https://www.unicode.org/Public/MAPPINGS/VENDORS/ADOBE/%s" stem)))
     ((equal fmt "UNICODE2")
      (setq source (format "https://www.unicode.org/Public/MAPPINGS/VENDORS/MICSFT/WINDOWS/%s" stem)))
     ((equal fmt "YASUOKA")
      (setq source (format "http://kanji.zinbun.kyoto-u.ac.jp/~yasuoka/ftp/CJKtable/%s.Z" stem)))
     ((equal fmt "KANJI-DATABASE")
      (setq source "http://kanji-database.cvs.sourceforge.net/viewvc/*checkout*/kanji-database/kanji-database/data/cns2ucsdkw.txt?revision=1.4"))
     (t (error "Unknown mapconv format: %s" fmt)))
    (let* ((header (if source
                       (format "# Generated from %s which is a copy of\n# %s\n" file-note source)
                     (format "# Generated from %s\n" file-note)))
           (raw-in (let ((b (std-fs-read-bytes (std-path-join (list repo src-rel)))))
                     (if (string-prefix-p "GLIBC" fmt) (std-gzip-decompress b) b)))
           (filtered (bootstrap-resources--pipe-run
                      repo env "sed" (list "-n" "-e" (concat sed-pat "p")) raw-in))
           (sed-rule nil)
           (sort-args nil)
           (awk-after nil))
      (cond
       ((equal fmt "GLIBC-1")
        (setq sed-rule '("s,<U\\([^>]*\\)>[ \t]*/x\\(..\\).*,0x\\2 0x\\1,")))
       ((equal fmt "GLIBC-2")
        (setq sed-rule '("s,<U\\([^>]*\\)>[ \t]*/x\\(..\\)/x\\(..\\).*,0x\\2\\3 0x\\1,")))
       ((equal fmt "GLIBC-2-7")
        (setq sed-rule '("s/xa/x2/g" "s/xb/x3/g" "s/xc/x4/g" "s/xd/x5/g" "s/xe/x6/g" "s/xf/x7/g"
                         "s,<U\\([^>]*\\)>[ \t]*/x\\(..\\)/x\\(..\\).*,0x\\2\\3 0x\\1,")))
       ((equal fmt "CZYBORRA")
        (setq sed-rule '("s/=\\(..\\)[^U]*U+\\([0-9A-F]*\\).*/0x\\1 0x\\2/")))
       ((equal fmt "IANA")
        (setq sed-rule '("s/\\(0x[0-9A-Fa-f]*\\)[^0]*\\(0x[0-9A-Fa-f]*\\).*/\\1 \\2/")))
       ((equal fmt "UNICODE")
        (setq sed-rule '("s/\\([0-9A-F]*\\)[^0-9A-F]*\\([0-9A-F]*\\).*/0x\\2 0x\\1/")
              sort-args '("-r")))
       ((equal fmt "UNICODE2")
        (setq sed-rule '("s/\\([0-9A-Fx]*\\)[^0]*\\([0-9A-Fx]*\\).*/\\1 \\2/")
              awk-after '("-n" "-k" "4,4")))
       ((equal fmt "YASUOKA")
        (setq sed-rule '("s/\\([0-9A-F]*\\)[^0]*0-\\([0-9]*\\).*/0x\\2 0x\\1/")))
       ((equal fmt "KANJI-DATABASE")
        (setq sed-rule '("s/...\\(....\\) U+\\([0-9A-F]*\\).*/0x\\1 0x\\2/"))))
      (let* ((sed-args (apply #'append (mapcar (lambda (r) (list "-e" r)) sed-rule)))
             (data (bootstrap-resources--pipe-run repo env "sed" sed-args filtered)))
        (if (equal fmt "UNICODE2")
            (progn
              (when (and awk-rel (not (string-empty-p awk-rel)))
                (setq data (bootstrap-resources--pipe-run repo env "gawk" (list "-f" awk-rel) data)))
              (setq data (bootstrap-resources--pipe-run repo env "sort" awk-after data)))
          (setq data (bootstrap-resources--pipe-run repo env "sort" sort-args data))
          (when (and awk-rel (not (string-empty-p awk-rel)) (not (equal fmt "UNICODE")))
            (setq data (bootstrap-resources--pipe-run repo env "gawk" (list "-f" awk-rel) data))))
        (concat header data)))))

(defun bootstrap-resources--eval-simple-cmd (repo env words stdin-bytes)
  "Execute one simple charset command WORDS with optional STDIN-BYTES."
  (when (string-prefix-p "AWK=" (car words))
    (pop words))
  (let ((cmd (car words))
        (args (cdr words))
        (in-file nil)
        (clean-args nil))
    (while args
      (let ((a (pop args)))
        (if (equal a "<")
            (setq in-file (pop args))
          (push a clean-args))))
    (setq args (nreverse clean-args))
    (when in-file
      (setq stdin-bytes (std-fs-read-bytes (std-path-join (list repo in-file)))))
    (cond
     ((equal cmd "admin/charsets/mapconv")
      (bootstrap-resources--run-mapconv repo env (nth 0 args) (nth 1 args) (nth 2 args) (nth 3 args)))
     ((equal cmd "echo")
      (concat (mapconcat #'identity args " ") "\n"))
     ((equal cmd "cat")
      (if args
          (apply #'concat (mapcar (lambda (f) (std-fs-read-bytes (std-path-join (list repo f)))) args))
        (or stdin-bytes "")))
     ((equal cmd "gunzip")
      (let ((file (cl-find-if (lambda (x) (not (string-prefix-p "-" x))) args)))
        (std-gzip-decompress (if file (std-fs-read-bytes (std-path-join (list repo file))) stdin-bytes))))
     ((or (equal cmd "sed") (equal cmd "gawk"))
      (bootstrap-resources--pipe-run repo env cmd args stdin-bytes))
     (t (error "Unsupported charset command: %s" cmd)))))

(defun bootstrap-resources--eval-charset-tokens (repo env tokens)
  "Evaluate tokenized charset pipeline TOKENS supporting &&, |, (), <, >."
  (let ((out-chunks nil)
        (out-file nil)
        (n (length tokens))
        (i 0))
    (when (and (>= n 2)
               (equal (nth (- n 2) tokens) '(op . ">")))
      (setq out-file (cdr (nth (1- n) tokens)))
      (setq n (- n 2)))
    (while (< i n)
      (let ((tok (nth i tokens)))
        (cond
         ((equal tok '(op . "&&")) (setq i (1+ i)))
         ((equal tok '(op . "("))
          (let ((depth 1) (j (1+ i)) (inner nil))
            (while (and (< j n) (> depth 0))
              (let ((t2 (nth j tokens)))
                (cond ((equal t2 '(op . "(")) (setq depth (1+ depth)))
                      ((equal t2 '(op . ")")) (setq depth (1- depth))))
                (when (> depth 0) (push t2 inner))
                (setq j (1+ j))))
            (push (bootstrap-resources--eval-charset-tokens repo env (nreverse inner)) out-chunks)
            (setq i j)))
         (t
          (let ((pipe-cmds nil)
                (cur-words nil)
                (done nil))
            (while (and (< i n) (not done))
              (let ((t2 (nth i tokens)))
                (cond
                 ((equal t2 '(op . "&&")) (setq done t))
                 ((equal t2 '(op . "|"))
                  (push (nreverse cur-words) pipe-cmds)
                  (setq cur-words nil i (1+ i)))
                 ((equal t2 '(op . "<"))
                  (push "<" cur-words)
                  (setq i (1+ i))
                  (when (< i n)
                    (push (cdr (nth i tokens)) cur-words)
                    (setq i (1+ i))))
                 ((equal (car t2) 'word)
                  (push (cdr t2) cur-words)
                  (setq i (1+ i)))
                 (t (setq done t)))))
            (when cur-words
              (push (nreverse cur-words) pipe-cmds))
            (let ((bytes nil))
              (dolist (cmd (nreverse pipe-cmds))
                (setq bytes (bootstrap-resources--eval-simple-cmd repo env cmd bytes)))
              (push (or bytes "") out-chunks)))))))
    (let ((joined (apply #'concat (nreverse out-chunks))))
      (if out-file
          (let ((dest (std-path-join (list repo out-file))))
            (std-fs-mkdir-p (directory-file-name (file-name-directory dest)))
            (std-fs-write-bytes dest joined t)
            joined)
        joined))))

(defun bootstrap-resources--charsets (repo log-dir seq-ref recipes)
  "Generate charsets, charscript.el, and emoji-zwj.el under REPO."
  (let ((gawk (executable-find "gawk")))
    (unless gawk
      (error "GNU awk (gawk) is required"))
    (let* ((env (bootstrap-resources--env repo gawk))
           (rows (sort (copy-sequence (gethash "charsets" recipes))
                       (lambda (a b)
                         (let ((fa (equal (gethash "output" a) "admin/charsets/jisx2131-filter"))
                               (fb (equal (gethash "output" b) "admin/charsets/jisx2131-filter")))
                           (and fa (not fb)))))))
      (dolist (row rows)
        (let* ((out-rel (gethash "output" row))
               (dest (std-path-join (list repo out-rel))))
          (std-fs-mkdir-p (directory-file-name (file-name-directory dest)))
          (bootstrap-resources--eval-charset-tokens
           repo env (bootstrap-resources--tokenize-shell (gethash "shell" row)))))
      (bootstrap-resources--exec
       repo log-dir seq-ref gawk
       (list "-f" "admin/unidata/blocks.awk"
             "admin/unidata/Blocks.txt" "admin/unidata/emoji-data.txt")
       repo "lisp/international/charscript.el")
      (bootstrap-resources--exec
       repo log-dir seq-ref gawk
       (list "-f" "admin/unidata/emoji-zwj.awk"
             "admin/unidata/emoji-zwj-sequences.txt"
             "admin/unidata/emoji-sequences.txt"
             "admin/unidata/emoji-variation-sequences.txt"
             "admin/unidata/emoji-test.txt")
       repo "lisp/international/emoji-zwj.el"))))

(defun bootstrap-resources--subdirs (repo)
  "Generate lisp/subdirs.el from directory layout under REPO."
  (let* ((lisp-dir (std-path-join (list repo "lisp")))
         (dirs nil))
    (dolist (name (directory-files lisp-dir nil nil t))
      (let ((full (std-path-join (list lisp-dir name))))
        (when (and (file-directory-p full)
                   (not (member name '("term" "RCS" "CVS" "Old")))
                   (not (string-prefix-p "." name))
                   (not (string-prefix-p "=" name)))
          (push name dirs))))
    (setq dirs (sort dirs #'string<))
    (let* ((rev (nreverse dirs))
           (ordered (append (cl-remove "obsolete" rev :test #'equal)
                            (when (member "obsolete" rev) (list "obsolete"))))
           (text (concat ";; Generated from owned Lisp directory names. -*- lexical-binding: t -*-\n"
                         "(normal-top-level-add-to-load-path '("
                         (mapconcat #'std-json-stringify ordered " ")
                         "))\n"
                         ";; Local Variables:\n;; no-byte-compile: t\n;; no-update-autoloads: t\n;; End:\n")))
      (std-fs-write-string (std-path-join (list lisp-dir "subdirs.el")) text t))))

(defun bootstrap-resources--unicode (repo log-dir seq-ref program recipes)
  "Generate Unicode property tables and emoji-labels.el under REPO."
  (let* ((src (std-fs-read-string (std-path-join (list repo "admin" "unidata" "UnicodeData.txt"))))
         (lines (split-string src "\n" t))
         (out-lines nil))
    (dolist (line lines)
      (let ((semi (string-search ";" line)))
        (when semi
          (let ((head (substring line 0 semi))
                (rest (substring line (1+ semi))))
            (push (concat "(#x" head " \"" (replace-regexp-in-string ";" "\" \"" rest t t) "\")") out-lines)))))
    (std-fs-write-string
     (std-path-join (list repo "admin" "unidata" "unidata.txt"))
     (concat (mapconcat #'identity (nreverse out-lines) "\n") "\n")
     t))
  (let* ((u-recipes (gethash "unicode" recipes))
         (missing nil))
    (dolist (args u-recipes)
      (let ((pos (cl-position "unidata-gen-file" args :test #'equal)))
        (when pos
          (let ((rel (nth (1+ pos) args)))
            (unless (file-regular-p (std-path-join (list repo rel)))
              (setq missing t))))))
    (when missing
      (dolist (rel '("lisp/international/charprop.el" "lisp/international/charprop.elc"))
        (let ((p (std-path-join (list repo rel))))
          (when (file-exists-p p) (delete-file p)))))
    (bootstrap-resources--lisp
     repo log-dir seq-ref program
     (list "-L" "admin/unidata" "-f" "batch-byte-compile" "admin/unidata/unidata-gen.el"))
    (let ((sorted (sort (copy-sequence u-recipes)
                        (lambda (a b)
                          (let ((ca (member "unidata-gen-charprop" a))
                                (cb (member "unidata-gen-charprop" b)))
                            (and (not ca) cb)))))
          (unidata-dir (std-path-join (list repo "admin" "unidata"))))
      (dolist (args sorted)
        (let ((abs-args (mapcar (lambda (a)
                                  (if (or (string-prefix-p "admin/" a) (string-prefix-p "lisp/" a))
                                      (std-path-join (list repo a))
                                    a))
                                args)))
          (bootstrap-resources--lisp repo log-dir seq-ref program abs-args unidata-dir))))
    (bootstrap-resources--lisp
     repo log-dir seq-ref program
     (list "-l" "international/emoji" "-f" "emoji--generate-file"
           (std-path-join (list repo "lisp" "international" "emoji-labels.el"))))))

(defun bootstrap-resources--leim (repo log-dir seq-ref program recipes)
  "Generate LEIM Quail files and leim-list.el under REPO."
  (std-fs-mkdir-p (std-path-join (list repo "lisp" "leim" "quail")))
  (dolist (args (gethash "leim" recipes))
    (bootstrap-resources--lisp repo log-dir seq-ref program args))
  (let ((target (std-path-join (list repo "lisp" "leim" "leim-list.el"))))
    (when (file-exists-p target) (delete-file target))
    (bootstrap-resources--lisp
     repo log-dir seq-ref program
     (list "-l" "international/quail" "--eval"
           (format "(update-leim-list-file %s)"
                   (std-json-stringify (std-path-join (list repo "lisp" "leim"))))))
    (let ((ext-lines (split-string (std-fs-read-string (std-path-join (list repo "leim" "leim-ext.el"))) "\n"))
          (app nil)
          (case-fold-search nil))
      (dolist (line ext-lines)
        (cond
         ((not (string-prefix-p ";" line)) (push line app))
         ((string-match "\\`\\(;+;*\\)inc " line)
          (push (replace-match "\\1 " t nil line) app))))
      (std-fs-write-string target (concat (std-fs-read-string target) (mapconcat #'identity (nreverse app) "\n")) t))
    (copy-file target (std-path-join (list repo "leim" "leim-list.el")) t)))

(defun bootstrap-resources--grammars (repo log-dir seq-ref program)
  "Generate Bovine and Wisent parser tables under REPO."
  (dolist (row bootstrap-resources--program-products)
    (let ((maker (nth 0 row))
          (source (nth 1 row))
          (target (nth 2 row)))
      (unless (equal maker "pinyin")
        (let ((fn (if (equal maker "bovine") "bovine-batch-make-parser" "wisent-batch-make-parser"))
              (lib (concat "semantic/" (if (equal maker "bovine") "bovine" "wisent") "/grammar"))
              (dest (std-path-join (list repo target))))
          (std-fs-mkdir-p (directory-file-name (file-name-directory dest)))
          (bootstrap-resources--lisp repo log-dir seq-ref program
                                     (list "-l" lib "-f" fn "-o" dest (std-path-join (list repo source)))))))))

(defun bootstrap-resources--indexes (repo log-dir seq-ref program)
  "Generate loaddefs, cus-load.el, and finder-inf.el under REPO."
  (let* ((lisp-dir (std-path-join (list repo "lisp")))
         (dirs (list "."))
         (sub nil))
    (dolist (p (std-fs-glob lisp-dir "**/*"))
      (when (file-directory-p p)
        (let* ((rel (file-relative-name p lisp-dir))
               (parts (split-string rel "/")))
          (unless (cl-some (lambda (x) (or (string-prefix-p "." x) (member x '("obsolete" "term")))) parts)
            (push rel sub)))))
    (setq dirs (append dirs (sort sub #'string<)))
    (bootstrap-resources--lisp repo log-dir seq-ref program
                               (list "-f" "batch-byte-compile" "emacs-lisp/loaddefs-gen.el") lisp-dir)
    (bootstrap-resources--lisp repo log-dir seq-ref program
                               (append (list "-l" "emacs-lisp/loaddefs-gen.elc" "-f" "loaddefs-generate--emacs-batch") dirs)
                               lisp-dir)
    (bootstrap-resources--lisp repo log-dir seq-ref program
                               (append (list "-l" "cus-dep" "--eval" "(setq generated-custom-dependencies-file \"cus-load.el\")"
                                             "-f" "custom-make-dependencies") dirs)
                               lisp-dir)
    (bootstrap-resources--lisp repo log-dir seq-ref program
                               (append (list "-l" "finder" "--eval" "(setq generated-finder-keywords-file \"finder-inf.el\")"
                                             "-f" "finder-compile-keywords-make-dist")
                                       (cl-remove-if (lambda (d) (string-prefix-p "leim" d)) dirs))
                               lisp-dir)))

(defun bootstrap-resources--compile-group (repo log-dir seq-ref program files &optional native parsers required prefer-newer)
  "Compile a batch of FILES into .elc and verify receipt under REPO."
  (when files
    (let* ((receipt (std-path-join (list log-dir (format "bytecode-%04d.tsv" (1+ (car seq-ref))))))
           (expr (format "(let ((files '%s) (failed nil)) (require 'bytecomp) (with-temp-file %s (dolist (file files) (condition-case err (let* ((result (byte-compile-file file)) (status (cond ((eq result 'no-byte-compile) \"skipped\") (result \"compiled\") (t \"failed\")))) (when (null result) (setq failed t)) (insert status \"\\t\" file \"\\n\")) (error (setq failed t) (insert \"failed\\t\" file \"\\t\" (format \"%%S\" err) \"\\n\"))))) (when failed (kill-emacs 1)))"
                         (concat "(" (mapconcat #'std-json-stringify files " ") ")")
                         (std-json-stringify receipt)))
           (charprop (std-path-join (list repo "lisp" "international" "charprop.el")))
           (args (list "--eval" "(setq byte-compile-error-on-warn nil org--inhibit-version-check t native-comp-jit-compilation nil)")))
      (when (file-regular-p charprop)
        (setq args (append args (list "--eval" "(require 'charprop \"international/charprop\")"))))
      (when native
        (setq args (append args (list "--eval" "(setq native-comp-enable-subr-trampolines nil)" "-l" "comp"))))
      (when parsers
        (setq args (append args (list "-l" "cl-extra"))))
      (setq args (append args (list "--eval" expr)))
      (bootstrap-resources--lisp repo log-dir seq-ref program args repo prefer-newer)
      (let ((rows (mapcar (lambda (l) (split-string l "\t"))
                          (split-string (std-fs-read-string receipt) "\n" t))))
        (unless (= (length rows) (length files))
          (error "Incomplete release bytecode receipt"))
        (cl-loop for p in files
                 for row in rows do
                 (unless (and (= (length row) 2) (equal (nth 1 row) p))
                   (error "Invalid release bytecode receipt"))
                 (let ((elc (concat (file-name-sans-extension p) ".elc")))
                   (if (and (equal (nth 0 row) "skipped") (not required))
                       (when (file-exists-p elc)
                         (error "Unexpected skipped bytecode: %s" (file-relative-name p repo)))
                     (unless (and (equal (nth 0 row) "compiled") (file-regular-p elc))
                       (error "Missing release bytecode: %s" (file-relative-name elc repo))))))))))

(defun bootstrap-resources--library-corrections (repo log-dir seq-ref program)
  "Generate, compile, and seal library corrections for repository root REPO."
  (let* ((ed-repo (std-path-join (list repo "editor")))
         (prepared (cdr (library-corrections-recipe repo)))
         (features (mapcar (lambda (pair) (gethash "feature" (car pair))) prepared)))
    (when features
      (bootstrap-resources--lisp
       ed-repo log-dir seq-ref program
       (list "--eval" (format "(dolist (name (quote (%s))) (when (featurep (intern name)) (error \"Product library correction is already preloaded: %%s\" name)))"
                              (mapconcat #'std-json-stringify features " ")))))
    (let ((files (library-corrections-generate repo)))
      (dolist (f files)
        (bootstrap-resources--compile-group ed-repo log-dir seq-ref program (list f) nil nil t t))
      (library-corrections-seal repo))))

(defun bootstrap-resources--bytecode (repo log-dir seq-ref program scopes)
  "Byte-compile either explicit SCOPES or full owned Lisp tree under REPO."
  (let ((lisp-dir (file-truename (std-path-join (list repo "lisp")))))
    (if scopes
        (let ((files nil))
          (dolist (name scopes)
            (let ((p (file-truename (expand-file-name name repo))))
              (unless (and (or (equal p lisp-dir) (file-in-directory-p p lisp-dir))
                           (file-exists-p p))
                (error "Bytecode scope must be an existing owned Lisp path: %s" name))
              (if (file-directory-p p)
                  (dolist (f (sort (std-fs-glob p "**/*.el") #'string<))
                    (push f files))
                (push p files))))
          (setq files (cl-remove-duplicates (nreverse files) :test #'equal :from-end t))
          (dolist (f files)
            (let ((elc (concat (file-name-sans-extension f) ".elc")))
              (when (file-exists-p elc) (delete-file elc))))
          (while files
            (let ((chunk (cl-subseq files 0 (min 40 (length files)))))
              (bootstrap-resources--compile-group repo log-dir seq-ref program chunk nil nil nil t)
              (setq files (nthcdr (length chunk) files)))))
      (let* ((all-files (sort (cl-remove-if (lambda (p) (string-prefix-p "." (file-name-nondirectory p)))
                                            (std-fs-glob lisp-dir "**/*.el"))
                              #'string<))
             (grammars (delq nil (mapcar (lambda (row)
                                           (unless (equal (nth 0 row) "pinyin")
                                             (file-truename (std-path-join (list repo (nth 2 row))))))
                                         bootstrap-resources--program-products))))
        (dolist (g grammars)
          (unless (file-regular-p g)
            (error "Missing generated parser input: %s" (file-relative-name g repo))))
        (let ((native-file (std-path-join (list log-dir "bootstrap-native.txt"))))
          (bootstrap-resources--lisp
           repo log-dir seq-ref program
           (list "--eval" (format "(with-temp-file %s (prin1 (featurep 'native-compile) (current-buffer)))"
                                  (std-json-stringify native-file))))
          (let* ((ntxt (string-trim (std-fs-read-string native-file)))
                 (native (cond ((equal ntxt "t") t)
                               ((equal ntxt "nil") nil)
                               (t (error "Invalid owned native capability: %s" ntxt))))
                 (c-names (append '("macroexp" "cconv" "byte-opt" "bytecomp")
                                  (when native '("comp" "comp-cstr" "comp-common" "comp-run"))
                                  '("loaddefs-gen" "radix-tree" "cl-extra")))
                 (compiler (mapcar (lambda (n) (file-truename (std-path-join (list lisp-dir "emacs-lisp" (concat n ".el"))))) c-names))
                 (main-raw (mapcar (lambda (n) (file-truename (std-path-join (list lisp-dir (concat n ".el")))))
                                   '("emacs-lisp/eieio" "emacs-lisp/eieio-base" "cedet/semantic/db"
                                     "emacs-lisp/cconv" "international/ja-dic-cnv" "org/ox" "org/ox-texinfo"
                                     "org/org-macro" "org/org-element" "org/oc" "org/ol" "emacs-lisp/cl-lib")))
                 (main (cl-remove-if (lambda (p) (member p compiler)) main-raw)))
            (dolist (p (append compiler main))
              (unless (file-regular-p p)
                (error "Missing release Lisp input: %s" (file-relative-name p repo))))
            (dolist (elc (std-fs-glob lisp-dir "**/*.elc"))
              (delete-file elc))
            (dolist (p compiler)
              (bootstrap-resources--compile-group repo log-dir seq-ref program (list p) native nil t nil))
            (dolist (p main)
              (bootstrap-resources--compile-group repo log-dir seq-ref program (list p) native t t t))
            (let* ((skip (append compiler main grammars))
                   (rem (cl-remove-if (lambda (p) (member p skip)) all-files)))
              (while rem
                (let ((chunk (cl-subseq rem 0 (min 40 (length rem)))))
                  (bootstrap-resources--compile-group repo log-dir seq-ref program chunk native t nil t)
                  (setq rem (nthcdr (length chunk) rem)))))
            (bootstrap-resources--compile-group repo log-dir seq-ref program grammars native t t t)
            ;; REPO is the editor root; the correction recipe and its source
            ;; inputs resolve from the repository root.
            (bootstrap-resources--library-corrections
             (directory-file-name (file-name-directory (directory-file-name repo)))
             log-dir seq-ref program)))))))

(defun bootstrap-resources--list (recipes family)
  "Print resource generation plan for FAMILY from RECIPES."
  (let ((selected (cond
                   ((equal family "all") (cddr bootstrap-resources--families))
                   ((equal family "base") '("charsets" "subdirs" "versions" "module-api"))
                   (t (list family)))))
    (dolist (fam selected)
      (princ (concat fam "\n"))
      (cond
       ((equal fam "charsets")
        (dolist (row (gethash "charsets" recipes))
          (princ (format "  %s\n" (gethash "output" row)))))
       ((equal fam "unicode")
        (dolist (row (gethash "unicode" recipes))
          (let ((pos (cl-position "-f" row :test #'equal)))
            (princ (format "  %s\n" (nth (+ pos 2) row))))))))))

(when (and noninteractive
           load-file-name
           (let ((sc (cadr (or (member "--script" command-line-args)
                               (member "-scriptload" command-line-args)))))
             (and sc (equal (file-truename sc) (file-truename load-file-name)))))
  (let* ((raw command-line-args-left)
         (args (if (equal (car raw) "--") (cdr raw) raw))
         (script-file (expand-file-name load-file-name))
         (repo (directory-file-name (file-name-directory (directory-file-name (file-name-directory script-file)))))
         (family "all")
         (program nil)
         (list-only nil)
         (scopes nil))
    (setq command-line-args-left nil)
    (while args
      (let ((tok (pop args)))
        (cond
         ((equal tok "--family") (setq family (pop args)))
         ((equal tok "--program") (setq program (pop args)))
         ((equal tok "--all-bytecode") nil)
         ((equal tok "--list") (setq list-only t))
         ((string-prefix-p "-" tok)
          (bootstrap-resources--die "unknown option: %s" tok))
         (t (push tok scopes)))))
    (setq scopes (nreverse scopes))
    (unless (member family bootstrap-resources--families)
      (bootstrap-resources--die "invalid family: %s" family))
    (when (and scopes (not (equal family "bytecode")))
      (bootstrap-resources--die "positional paths apply only to --family bytecode"))
    (let* ((abs-repo (file-truename (expand-file-name repo)))
           (recipes (std-json-parse (std-fs-read-string (std-path-join (list abs-repo "build-support" "generator-recipes.json"))))))
      (if list-only
          (bootstrap-resources--list recipes family)
        (when (and (member family '("all" "unicode" "leim" "grammars" "indexes" "bytecode" "ja-dic" "library-corrections"))
                   (null program))
          (bootstrap-resources--die "this resource family requires --program with the explicitly selected owned build"))
        (let* ((prog-abs (when program (file-truename (expand-file-name program abs-repo))))
               (ed-repo (std-path-join (list abs-repo "editor")))
               (log-dir (std-path-join (list abs-repo "build" "generation" (format "%d" (emacs-pid)))))
               (seq-ref (list 0)))
          (std-fs-mkdir-p log-dir)
          (condition-case err
              (cond
               ((equal family "module-api") (module-api-render abs-repo))
               ((equal family "versions") (version-resources-render abs-repo))
               ((equal family "subdirs") (bootstrap-resources--subdirs ed-repo))
               ((equal family "charsets") (bootstrap-resources--charsets ed-repo log-dir seq-ref recipes))
               ((equal family "base")
                (library-corrections-generate abs-repo)
                (bootstrap-resources--charsets ed-repo log-dir seq-ref recipes)
                (bootstrap-resources--subdirs ed-repo)
                (version-resources-render abs-repo)
                (module-api-render abs-repo))
               ((equal family "unicode") (bootstrap-resources--unicode ed-repo log-dir seq-ref prog-abs recipes))
               ((equal family "leim") (bootstrap-resources--leim ed-repo log-dir seq-ref prog-abs recipes))
               ((equal family "ja-dic")
                (std-fs-mkdir-p (std-path-join (list ed-repo "lisp" "leim" "ja-dic")))
                (bootstrap-resources--lisp ed-repo log-dir seq-ref prog-abs (gethash "ja-dic" recipes)))
               ((equal family "grammars") (bootstrap-resources--grammars ed-repo log-dir seq-ref prog-abs))
               ((equal family "indexes") (bootstrap-resources--indexes ed-repo log-dir seq-ref prog-abs))
               ((equal family "bytecode") (bootstrap-resources--bytecode ed-repo log-dir seq-ref prog-abs scopes))
               ((equal family "library-corrections") (bootstrap-resources--library-corrections abs-repo log-dir seq-ref prog-abs))
               ((equal family "doc") (gen-doc-write-owned abs-repo))
               ((equal family "all")
                (module-api-render abs-repo)
                (bootstrap-resources--unicode ed-repo log-dir seq-ref prog-abs recipes)
                (bootstrap-resources--leim ed-repo log-dir seq-ref prog-abs recipes)
                (std-fs-mkdir-p (std-path-join (list ed-repo "lisp" "leim" "ja-dic")))
                (bootstrap-resources--lisp ed-repo log-dir seq-ref prog-abs (gethash "ja-dic" recipes))
                (bootstrap-resources--grammars ed-repo log-dir seq-ref prog-abs)
                (bootstrap-resources--indexes ed-repo log-dir seq-ref prog-abs)
                (bootstrap-resources--bytecode ed-repo log-dir seq-ref prog-abs nil)
                (gen-doc-write-owned abs-repo)))
            (error
             (bootstrap-resources--die "bootstrap %s: %s" family (error-message-string err)))))))))

(provide 'bootstrap-resources)
;;; bootstrap-resources.el ends here
