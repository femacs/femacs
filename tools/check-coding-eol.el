;;; check-coding-eol.el --- Differential EOL conversion gate -*- lexical-binding: t; -*-

;;; Commentary:
;; Pure Elisp replacement for tools/check-coding-eol.py.

;;; Code:

(require 'cl-lib)
(require 'std/fs)
(require 'std/path)
(require 'std/proc)

(defun check-coding-eol--die (msg &rest args)
  "Print MSG formatted with ARGS to stderr and exit non-zero."
  (princ (concat (apply #'format msg args) "\n") #'external-debugging-output)
  (kill-emacs 1))

(defun check-coding-eol--bytes (&rest octets)
  "Build unibyte string from OCTETS."
  (apply #'unibyte-string octets))

(defconst check-coding-eol--cases
  (list
   (list "ascii-crlf-file"
         "a\r\nb\r\nc\r\n"
         "(with-temp-buffer (insert-file-contents \"{file}\") (buffer-string))")
   (list "ascii-lf-file"
         "a\nb\nc\n"
         "(with-temp-buffer (insert-file-contents \"{file}\") (buffer-string))")
   (list "ascii-cr-only-file"
         "a\rb\rc\r"
         "(with-temp-buffer (insert-file-contents \"{file}\") (buffer-string))")
   (list "ascii-crlf-forced-utf-8-dos"
         "a\r\nb\r\nc\r\n"
         "(with-temp-buffer (let ((coding-system-for-read 'utf-8-dos)) (insert-file-contents \"{file}\") (buffer-string)))")
   (list "ascii-crlf-forced-utf-8-unix"
         "a\r\nb\r\nc\r\n"
         "(with-temp-buffer (let ((coding-system-for-read 'utf-8-unix)) (insert-file-contents \"{file}\") (buffer-string)))")
   (list "gb2312-crlf-file"
         (check-coding-eol--bytes #xb0 #xa2 #xb0 #xa1 #xba #xc7 ?\r ?\n #xb0 #xae #xb0 #xa7 #xb0 #xa4 ?\r ?\n)
         "(with-temp-buffer (insert-file-contents \"{file}\") (buffer-string))")
   (list "gb2312-lf-file"
         (check-coding-eol--bytes #xb0 #xa2 #xb0 #xa1 #xba #xc7 ?\n #xb0 #xae #xb0 #xa7 #xb0 #xa4 ?\n)
         "(with-temp-buffer (insert-file-contents \"{file}\") (buffer-string))")
   (list "gb2312-forced-dos"
         (check-coding-eol--bytes #xb0 #xa2 #xb0 #xa1 #xba #xc7 ?\r ?\n #xb0 #xae #xb0 #xa7 #xb0 #xa4 ?\r ?\n)
         "(with-temp-buffer (let ((coding-system-for-read 'chinese-iso-8bit-dos)) (insert-file-contents \"{file}\") (buffer-string)))")
   (list "latin1-crlf-forced-dos"
         (check-coding-eol--bytes #xb0 #xa2 #xb0 #xa1 ?\r ?\n #xb0 #xae ?\r ?\n)
         "(with-temp-buffer (let ((coding-system-for-read 'iso-latin-1-dos)) (insert-file-contents \"{file}\") (buffer-string)))")
   (list "string-utf-8-dos"
         nil
         "(decode-coding-string (string-make-unibyte \"a\\r\\nb\\r\\n\") 'utf-8-dos)")
   (list "string-utf-8"
         nil
         "(decode-coding-string (string-make-unibyte \"a\\r\\nb\\r\\n\") 'utf-8)")
   (list "string-undecided"
         nil
         "(decode-coding-string (string-make-unibyte \"a\\r\\nb\\r\\n\") 'undecided)")
   (list "string-latin-1-dos"
         nil
         "(decode-coding-string (string-make-unibyte \"a\\r\\nb\\r\\n\") 'iso-latin-1-dos)")
   (list "region-utf-8-dos"
         nil
         "(with-temp-buffer (insert \"a\\r\\nb\\r\\n\") (decode-coding-region (point-min) (point-max) 'utf-8-dos) (buffer-string))")
   (list "encode-utf-8-dos"
         nil
         "(encode-coding-string \"a\\nb\\n\" 'utf-8-dos)")
   (list "encode-utf-8-mac"
         nil
         "(encode-coding-string \"a\\nb\\n\" 'utf-8-mac)")))

(defun check-coding-eol--run-prog (program script lisp-dir locale)
  "Run PROGRAM on SCRIPT with EMACSLOADPATH set to LISP-DIR and LOCALE."
  (let ((env (make-hash-table :test 'equal)))
    (puthash "EMACSLOADPATH" lisp-dir env)
    (puthash "PATH" (or (getenv "PATH") "/usr/bin:/bin") env)
    (puthash "LANG" locale env)
    (puthash "LC_ALL" locale env)
    (let* ((res (std-proc-run program
                              (list "-Q" "--batch" "--eval" "(setq load-prefer-newer t)" "-l" script)
                              (list (list "env" env))))
           (stdout (or (gethash "stdout" res) ""))
           (marks nil))
      (dolist (line (split-string stdout "\n" t))
        (when (string-prefix-p "MARK " line)
          (let* ((rest (substring line 5))
                 (sp (string-search " " rest)))
            (when sp
              (push (cons (substring rest 0 sp) (string-trim (substring rest (1+ sp)))) marks)))))
      (unless marks
        (let* ((combined (string-trim (concat (or (gethash "stderr" res) "") stdout)))
               (tail (car (last (split-string combined "\n" t)))))
          (princ (format "%s: no readings (exit %s): %s\n" program (gethash "code" res) (or tail "")))))
      (nreverse marks))))

(defun check-coding-eol-run (repo port-bin ref-bin show-all locale)
  "Run EOL differential gate comparing PORT-BIN against REF-BIN under REPO."
  (unless (file-regular-p port-bin)
    (check-coding-eol--die "%s is missing: build the port's program" port-bin))
  (unless (file-regular-p ref-bin)
    (check-coding-eol--die "%s is missing: build the reference's program" ref-bin))
  (let* ((ev-root (std-path-join (list repo "build" "coding-eol")))
         (_ (std-fs-mkdir-p ev-root))
         (tmp (std-path-join (list ev-root (format "run-%d-%06x" (emacs-pid) (random #x1000000))))))
    (std-fs-mkdir-p tmp)
    (unwind-protect
        (let ((files (make-hash-table :test 'equal))
              (probe-lines (list "(setq print-escape-newlines t)"
                                 "(defun mark (label s) (princ (format \"MARK %s %S\\n\" label (append s nil))))")))
          (dolist (row check-coding-eol--cases)
            (let ((label (nth 0 row))
                  (data (nth 1 row))
                  (expr (nth 2 row)))
              (when data
                (let ((p (std-path-join (list tmp (concat label ".txt")))))
                  (std-fs-write-bytes p data t)
                  (puthash label p files)
                  (setq expr (replace-regexp-in-string "{file}" p expr t t))))
              (push (format "(mark \"%s\" %s)" label expr) probe-lines)))
          (let ((script (std-path-join (list tmp "probe.el"))))
            (std-fs-write-string script (concat (mapconcat #'identity (nreverse probe-lines) "\n") "\n") t)
            (let* ((reference (check-coding-eol--run-prog ref-bin script (std-path-join (list repo "emacs" "lisp")) locale))
                   (port (check-coding-eol--run-prog port-bin script (std-path-join (list repo "editor" "lisp")) locale))
                   (failures 0))
              (dolist (row check-coding-eol--cases)
                (let* ((label (nth 0 row))
                       (want (cdr (assoc label reference)))
                       (got (cdr (assoc label port))))
                  (if (and want (equal want got))
                      (when show-all
                        (princ (format "ok        %s: %s\n" label got)))
                    (setq failures (1+ failures))
                    (princ (format "DIFFERENT %s:\n    the reference %s\n    the port      %s\n"
                                   label (or want "nil") (or got "nil"))))))
              (princ (format "%d case(s), %d failure(s)\n" (length check-coding-eol--cases) failures))
              (when (> failures 0)
                (kill-emacs 1)))))
      (when (file-directory-p tmp)
        (delete-directory tmp t)))))

(when (and noninteractive
           load-file-name
           (let ((sc (cadr (or (member "--script" command-line-args)
                               (member "-scriptload" command-line-args)))))
             (and sc (equal (file-truename sc) (file-truename load-file-name)))))
  (let* ((raw command-line-args-left)
         (args (if (equal (car raw) "--") (cdr raw) raw))
         (script-file (expand-file-name load-file-name))
         (repo (directory-file-name (file-name-directory (directory-file-name (file-name-directory script-file)))))
         (port-bin (std-path-join (list repo "build" "port" "src" "temacs")))
         (ref-bin (std-path-join (list repo "build" "emacs-ref" "src" "emacs")))
         (show-all nil)
         (locale "en_US.UTF-8"))
    (setq command-line-args-left nil)
    (while args
      (let ((tok (pop args)))
        (cond
         ((equal tok "--port") (setq port-bin (expand-file-name (pop args) repo)))
         ((equal tok "--reference") (setq ref-bin (expand-file-name (pop args) repo)))
         ((equal tok "--show-all") (setq show-all t))
         ((equal tok "--locale") (setq locale (pop args)))
         (t (check-coding-eol--die "unknown option: %s" tok)))))
    (check-coding-eol-run repo port-bin ref-bin show-all locale)))

(provide 'check-coding-eol)
;;; check-coding-eol.el ends here
