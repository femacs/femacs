;;; check-android-layout.el --- Compare Android bionic record layouts vs NDK -*- lexical-binding: t; -*-

;;; Commentary:
;; Pure Elisp replacement for tools/check-android-layout.py.

;;; Code:

(require 'cl-lib)
(require 'std/fs)
(require 'std/path)
(require 'std/proc)

(defun check-android-layout--sdk-root ()
  "Locate Android SDK root directory."
  (let ((env (or (getenv "ANDROID_SDK_ROOT") (getenv "ANDROID_HOME"))))
    (if (and env (not (string-empty-p env)))
        env
      (expand-file-name "~/Library/Android/sdk"))))

(defun check-android-layout--toolchain ()
  "Find latest Android NDK LLVM bin directory or nil."
  (let ((ndk (std-path-join (list (check-android-layout--sdk-root) "ndk"))))
    (when (file-directory-p ndk)
      (let ((bins (sort (std-fs-glob ndk "*/toolchains/llvm/prebuilt/*/bin") #'string<)))
        (when bins (car (last bins)))))))

(defun check-android-layout--rows (baseline)
  "Read baseline TSV rows from BASELINE."
  (let ((out nil))
    (dolist (line (split-string (std-fs-read-string baseline) "\n"))
      (unless (or (string-blank-p line) (string-prefix-p "#" line))
        (let ((parts (split-string line "\t")))
          (when (>= (length parts) 5)
            (push (list (nth 0 parts) (nth 1 parts) (nth 2 parts)
                        (nth 3 parts) (nth 4 parts) (or (nth 5 parts) ""))
                  out)))))
    (nreverse out)))

(defun check-android-layout--measure (bindir run-root body includes)
  "Compile probe object in RUN-ROOT via BINDIR measuring size/offset BODY."
  (let* ((tmp (let ((dir (std-path-join (list run-root (format "m-%d-%06x" (emacs-pid) (random #x1000000))))))
                (std-fs-mkdir-p dir) dir))
         (src (concat "#include <stddef.h>\n"
                      (mapconcat (lambda (h) (format "#include <%s>\n" h)) includes "")
                      (format "char probe[%s];\n" body)))
         (c-path (std-path-join (list tmp "p.c")))
         (o-path (std-path-join (list tmp "p.o")))
         (clang (std-path-join (list bindir "clang")))
         (api-clang (std-path-join (list bindir "aarch64-linux-android21-clang")))
         (cc (if (file-exists-p api-clang) api-clang clang))
         (args (if (equal cc clang)
                   (list "--target=aarch64-linux-android21" "-c" c-path "-o" o-path)
                 (list "-c" c-path "-o" o-path))))
    (unwind-protect
        (progn
          (std-fs-write-string c-path src t)
          (let* ((res (std-proc-run cc args))
                 (code (or (gethash "code" res) 1)))
            (when (/= code 0)
              (princ (format "measurement failed for %S:\n%s\n"
                             body (string-trim (or (gethash "stderr" res) "")))
                     #'external-debugging-output)
              (kill-emacs 1)))
          (let* ((nm (std-path-join (list bindir "llvm-nm")))
                 (nres (std-proc-run nm (list "-S" "--defined-only" o-path)))
                 (found nil))
            (dolist (line (split-string (or (gethash "stdout" nres) "") "\n" t))
              (let ((p (split-string line "[ \t]+" t)))
                (when (and (not found) (>= (length p) 4) (equal (nth 3 p) "probe"))
                  (setq found (string-to-number (nth 1 p) 16)))))
            (unless found
              (princ (format "no probe symbol for %S\n" body) #'external-debugging-output)
              (kill-emacs 1))
            found))
      (when (file-directory-p tmp) (delete-directory tmp t)))))

(defun check-android-layout--rust-assertions (repo)
  "Scan Rust sources under REPO for size_of/offset_of assertions."
  (let ((found nil)
        (case-fold-search nil)
        (srcs nil))
    (dolist (d '("crates/lisp-vm/src/ported/src" "crates/lisp-vm/src/ported/lib"))
      (let ((dp (std-path-join (list repo d))))
        (when (file-directory-p dp)
          (dolist (p (std-fs-glob dp "**/*.rs"))
            (push p srcs)))))
    (dolist (p srcs)
      (let ((text (condition-case nil (std-fs-read-string p) (error nil)))
            (pos 0))
        (when text
          (while (string-match "size_of::<\\([A-Za-z0-9_]+\\)>[ \t\n]*()[ \t\n]*==[ \t\n]*\\([0-9]+\\)" text pos)
            (push (list (match-string 1 text) nil (string-to-number (match-string 2 text))) found)
            (setq pos (match-end 0)))
          (setq pos 0)
          (while (string-match "offset_of![ \t\n]*([ \t\n]*\\([A-Za-z0-9_]+\\)[ \t\n]*,[ \t\n]*\\([A-Za-z0-9_]+\\)[ \t\n]*)[ \t\n]*==[ \t\n]*\\([0-9]+\\)" text pos)
            (push (list (match-string 1 text) (match-string 2 text) (string-to-number (match-string 3 text))) found)
            (setq pos (match-end 0))))))
    (nreverse found)))

(defun check-android-layout--new-run-dir (repo requested)
  "Validate or create owned run scratch directory under REPO."
  (let ((abs-repo (file-truename repo))
        (build-d (file-truename (std-path-join (list repo "build"))))
        (cache-d (file-truename (std-path-join (list repo ".femacs-cache"))))
        (ref-d (file-truename (std-path-join (list repo "emacs")))))
    (if requested
        (let ((out (expand-file-name requested repo)))
          (when (or (file-symlink-p requested)
                    (file-exists-p out)
                    (not (or (file-in-directory-p out build-d)
                             (file-in-directory-p out cache-d)))
                    (equal out ref-d)
                    (file-in-directory-p out ref-d))
            (princ "layout output must be a fresh owned build/cache directory\n" #'external-debugging-output)
            (kill-emacs 1))
          (std-fs-mkdir-p out)
          out)
      (let ((base (std-path-join (list build-d "acceptance" "android-layout"))))
        (unless (and (file-in-directory-p base abs-repo)
                     (not (file-in-directory-p base ref-d)))
          (princ "default layout output escapes the owned build directory\n" #'external-debugging-output)
          (kill-emacs 1))
        (std-fs-mkdir-p base)
        (let ((run (std-path-join (list base (format "run-%d-%06x" (emacs-pid) (random #x1000000))))))
          (std-fs-mkdir-p run)
          run)))))

(when (and noninteractive
           load-file-name
           (let ((sc (cadr (or (member "--script" command-line-args)
                               (member "-scriptload" command-line-args)))))
             (and sc (equal (file-truename sc) (file-truename load-file-name)))))
  (let* ((raw command-line-args-left)
         (args (if (equal (car raw) "--") (cdr raw) raw))
         (script-file (expand-file-name load-file-name))
         (repo (directory-file-name (file-name-directory (directory-file-name (file-name-directory script-file)))))
         (baseline (std-path-join (list repo "docs" "baseline" "layout" "android-arm64.tsv")))
         (ndk-bin nil)
         (out-arg nil)
         (update nil)
         (list-only nil)
         (quiet nil)
         (case-fold-search nil))
    (setq command-line-args-left nil)
    (while args
      (let ((tok (pop args)))
        (cond
         ((equal tok "--ndk-bin") (setq ndk-bin (pop args)))
         ((equal tok "--out") (setq out-arg (pop args)))
         ((equal tok "--update") (setq update t))
         ((equal tok "--list") (setq list-only t))
         ((equal tok "--quiet") (setq quiet t))
         (t (princ (format "unknown option: %s\n" tok) #'external-debugging-output)
            (kill-emacs 2)))))
    (let ((table (check-android-layout--rows baseline)))
      (if list-only
          (dolist (row table)
            (princ (format "%-26s %-40s %s\n" (nth 0 row) (nth 3 row) (nth 4 row))))
        (let ((bins (or ndk-bin (check-android-layout--toolchain)))
              (run-root (check-android-layout--new-run-dir repo out-arg)))
          (unless bins
            (princ (format "check-android-layout: no NDK toolchain under %s\n"
                           (check-android-layout--sdk-root))
                   #'external-debugging-output)
            (kill-emacs 2))
          (let ((measured nil))
            (dolist (row table)
              (let* ((stem (nth 0 row))
                     (includes (cl-remove-if #'string-empty-p (split-string (nth 2 row) ",")))
                     (body (replace-regexp-in-string "STEM" stem (nth 3 row) t t))
                     (got (check-android-layout--measure bins run-root body includes)))
                (push (list stem (nth 1 row) (nth 2 row) (nth 3 row) got (nth 5 row)) measured)))
            (setq measured (nreverse measured))
            (if update
                (let ((lines (list "# Bionic layout baseline for the records whose sizes the port asserts."
                                   "# Regenerate: tools/check-android-layout.el --update"
                                   "# stem\tlink-name\theader\texpression\tvalue\tnote")))
                  (dolist (m measured)
                    (push (format "%s\t%s\t%s\t%s\t%d\t%s"
                                  (nth 0 m) (nth 1 m) (nth 2 m) (nth 3 m) (nth 4 m) (nth 5 m))
                          lines))
                  (std-fs-write-string baseline (concat (mapconcat #'identity (nreverse lines) "\n") "\n") t)
                  (princ (format "check-android-layout: rewrote %s (%d row(s))\n" baseline (length measured))))
              (let ((asserts (check-android-layout--rust-assertions repo))
                    (bad 0))
                (cl-loop for row in table
                         for m in measured do
                         (let* ((stem (nth 0 m))
                                (expr (nth 3 m))
                                (value (nth 4 m))
                                (note (nth 5 m))
                                (recorded (string-to-number (nth 4 row))))
                           (when (/= recorded value)
                             (princ (format "MISMATCH %s: the table says %d, the NDK measures %d (%s)\n"
                                            expr recorded value note))
                             (setq bad (1+ bad)))
                           (let* ((field (when (string-match "offsetof[^,]*,[ \t]*\\([A-Za-z0-9_]+\\)[ \t]*)" expr)
                                           (match-string 1 expr)))
                                  (hits (mapcar #'caddr
                                                (cl-remove-if-not
                                                 (lambda (a) (and (equal (nth 0 a) stem)
                                                                  (equal (nth 1 a) field)))
                                                 asserts))))
                             (cond
                              ((and hits (not (member value hits)))
                               (let ((uniq (sort (cl-remove-duplicates (copy-sequence hits)) #'<)))
                                 (princ (format "MISMATCH %s%s: the port asserts %s, the NDK measures %d\n"
                                                stem (if field (concat "." field) "")
                                                (mapconcat #'number-to-string uniq "/")
                                                value))
                                 (setq bad (1+ bad))))
                              ((and (not hits) (not quiet))
                               (princ (format "note %s: no port assertion (%s) - the NDK measures %d\n"
                                              stem expr value)))))))
                (princ (format "check-android-layout: %d row(s), %d mismatch(es)\n" (length measured) bad))
                (when (> bad 0) (kill-emacs 1))))))))))

(provide 'check-android-layout)
;;; check-android-layout.el ends here
