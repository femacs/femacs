;;; check-android-imports.el --- Audit libemacs.so DT_NEEDED imports vs NDK stubs -*- lexical-binding: t; -*-

;;; Commentary:
;; Pure Elisp replacement for tools/check-android-imports.py.

;;; Code:

(require 'cl-lib)
(require 'std/fs)
(require 'std/json)
(require 'std/path)
(require 'std/proc)

(defconst check-android-imports--target "aarch64-linux-android")
(defconst check-android-imports--default-so "build/port/aarch64-linux-android/libemacs.so")
(defconst check-android-imports--default-pending "build-support/baseline/android-imports-pending.txt")

(defun check-android-imports--die (msg &rest args)
  "Print MSG formatted with ARGS to stderr and exit non-zero."
  (princ (concat (apply #'format msg args) "\n") #'external-debugging-output)
  (kill-emacs 1))

(defun check-android-imports--ndk-bin ()
  "Find Android NDK LLVM bin directory."
  (let ((found nil))
    (dolist (env '("ANDROID_NDK_HOME" "ANDROID_NDK_ROOT"))
      (unless found
        (let ((root (getenv env)))
          (when (and root (not (string-empty-p root)) (file-directory-p root))
            (let ((cands (sort (std-fs-glob root "toolchains/llvm/prebuilt/*/bin") #'string<)))
              (when cands (setq found (car (last cands)))))))))
    (unless found
      (let* ((home (or (getenv "ANDROID_SDK_ROOT") (getenv "ANDROID_HOME")))
             (sdk (if (and home (not (string-empty-p home)))
                      home
                    (expand-file-name "~/Library/Android/sdk"))))
        (when (file-directory-p sdk)
          (let ((cands (sort (std-fs-glob sdk "ndk/*/toolchains/llvm/prebuilt/*/bin") #'string<)))
            (when cands (setq found (car (last cands))))))))
    (or found
        (check-android-imports--die
         "no NDK under $ANDROID_NDK_HOME / $ANDROID_SDK_ROOT / ~/Library/Android/sdk"))))

(defun check-android-imports--dyn-syms (nm lib defined-p)
  "Collect dynamic symbols in LIB via NM (defined if DEFINED-P else undefined)."
  (let* ((flag (if defined-p "--defined-only" "--undefined-only"))
         (res (std-proc-run nm (list "-D" flag lib)))
         (code (or (gethash "code" res) 1))
         (stdout (or (gethash "stdout" res) ""))
         (stderr (or (gethash "stderr" res) "")))
    (when (/= code 0)
      (error "llvm-nm failed (%d) for %s: %s" code lib (substring stderr 0 (min 2000 (length stderr)))))
    (let ((names (make-hash-table :test 'equal)))
      (dolist (line (split-string stdout "\n" t))
        (let ((parts (split-string line "[ \t]+" t)))
          (when parts
            (let* ((raw (car (last parts)))
                   (at (string-search "@" raw))
                   (sym (if at (substring raw 0 at) raw)))
              (puthash sym t names)))))
      names)))

(defun check-android-imports--readelf-d (readelf so)
  "Return stdout of READELF -d on SO."
  (let* ((res (std-proc-run readelf (list "-d" so)))
         (code (or (gethash "code" res) 1))
         (stdout (or (gethash "stdout" res) ""))
         (stderr (or (gethash "stderr" res) "")))
    (when (/= code 0)
      (error "llvm-readelf failed (%d) for %s: %s" code so (substring stderr 0 (min 2000 (length stderr)))))
    stdout))

(defun check-android-imports--binds-eagerly-p (text)
  "Return non-nil if dynamic section TEXT enables eager BIND_NOW binding."
  (if (string-search "BIND_NOW" text)
      t
    (let ((eager nil))
      (dolist (line (split-string text "\n"))
        (when (and (not eager) (string-search "FLAGS" line) (string-search "0x" line))
          (dolist (tok (split-string line "[ \t]+" t))
            (when (and (string-prefix-p "0x" tok)
                       (string-match-p "\\`0x[0-9a-fA-F]+\\'" tok)
                       (/= (logand (string-to-number (substring tok 2) 16) #x8) 0))
              (setq eager t)))))
      eager)))

(defun check-android-imports--port-def (repo name)
  "Locate Rust non-exported or exported definition for NAME under REPO."
  (let ((fn-rx (format "^\\(?:pub[ \t]+\\)?\\(?:unsafe[ \t]+\\)?\\(?:extern[ \t]+\"C\"[ \t]+\\)?fn %s[ \t]*[(<]"
                       (regexp-quote name)))
        (st-rx (format "^\\(?:pub[ \t]+\\)?static mut %s[ \t]*:" (regexp-quote name)))
        (case-fold-search nil)
        (found nil))
    (dolist (dir '("crates/lisp-vm/src/ported/src" "crates/lisp-vm/src/ported/lib" "crates/lisp-vm/src/ported/lib/include"))
      (let ((dp (std-path-join (list repo dir))))
        (when (file-directory-p dp)
          (dolist (p (sort (std-fs-glob dp "*.rs") #'string<))
            (unless found
              (let* ((lines (split-string (std-fs-read-string p) "\n"))
                     (idx 0))
                (dolist (line lines)
                  (when (and (not found) (or (string-match-p fn-rx line) (string-match-p st-rx line)))
                    (let* ((prev (if (> idx 0) (string-trim (nth (1- idx) lines)) ""))
                           (exported (string-search "no_mangle" prev)))
                      (setq found (concat (format "%s:%d" (file-relative-name p repo) (1+ idx))
                                          (if exported "" "  <- defined but NOT exported (`no_mangle` missing)")))))
                  (setq idx (1+ idx)))))))))
    (or found "")))

(when (and noninteractive
           load-file-name
           (let ((sc (cadr (or (member "--script" command-line-args)
                               (member "-scriptload" command-line-args)))))
             (and sc (equal (file-truename sc) (file-truename load-file-name)))))
  (let* ((raw command-line-args-left)
         (args (if (equal (car raw) "--") (cdr raw) raw))
         (script-file (expand-file-name load-file-name))
         (repo (directory-file-name (file-name-directory (directory-file-name (file-name-directory script-file)))))
         (so-rel check-android-imports--default-so)
         (api (or (getenv "ANDROID_NDK_API") "21"))
         (providers-dir nil)
         (pending-rel check-android-imports--default-pending)
         (write-pending nil)
         (json-out nil)
         (case-fold-search nil))
    (setq command-line-args-left nil)
    (while args
      (let ((tok (pop args)))
        (cond
         ((equal tok "--so") (setq so-rel (pop args)))
         ((equal tok "--api") (setq api (pop args)))
         ((equal tok "--providers-dir") (setq providers-dir (pop args)))
         ((equal tok "--pending") (setq pending-rel (pop args)))
         ((equal tok "--write-pending") (setq write-pending t))
         ((equal tok "--json") (setq json-out t))
         (t (check-android-imports--die "unknown option: %s" tok)))))
    (let ((so (expand-file-name so-rel repo)))
      (unless (file-regular-p so)
        (check-android-imports--die "%s does not exist: build it first (`femacs-build link-shared %s`)"
                                    so-rel check-android-imports--target))
      (let* ((bin-dir (check-android-imports--ndk-bin))
             (readelf (std-path-join (list bin-dir "llvm-readelf")))
             (nm (std-path-join (list bin-dir "llvm-nm"))))
        (dolist (tool (list readelf nm))
          (unless (file-exists-p tool)
            (check-android-imports--die "%s is missing: the NDK is incomplete" tool)))
        (let* ((re-text (check-android-imports--readelf-d readelf so))
               (eager (check-android-imports--binds-eagerly-p re-text))
               (needed nil)
               (pos 0))
          (while (string-match "(NEEDED)[ \t]+Shared library: \\[\\([^]]+\\)\\]" re-text pos)
            (push (match-string 1 re-text) needed)
            (setq pos (match-end 0)))
          (setq needed (nreverse needed))
          (let ((imports (check-android-imports--dyn-syms nm so nil))
                (provided (make-hash-table :test 'equal))
                (origins (make-hash-table :test 'equal))
                (unknown nil))
            (if providers-dir
                (let ((files (sort (std-fs-glob providers-dir "*.so") #'string<))
                      (by-name (make-hash-table :test 'equal)))
                  (unless files
                    (check-android-imports--die "no *.so in %s: nothing was measured" providers-dir))
                  (dolist (p files)
                    (unless (gethash (file-name-nondirectory p) by-name)
                      (puthash (file-name-nondirectory p) p by-name)))
                  (dolist (name needed)
                    (let ((src (gethash name by-name)))
                      (if (null src)
                          (push name unknown)
                        (maphash (lambda (sym _v)
                                   (puthash sym t provided)
                                   (let ((o (gethash sym origins)))
                                     (unless (member name o) (puthash sym (cons name o) origins))))
                                 (check-android-imports--dyn-syms nm src t))))))
              (let ((stubs (std-path-join (list (directory-file-name (file-name-directory bin-dir))
                                                "sysroot" "usr" "lib" check-android-imports--target api))))
                (dolist (name needed)
                  (let ((stub (std-path-join (list stubs name))))
                    (if (not (file-regular-p stub))
                        (push name unknown)
                      (maphash (lambda (sym _v)
                                 (puthash sym t provided)
                                 (let ((o (gethash sym origins)))
                                   (unless (member name o) (puthash sym (cons name o) origins))))
                               (check-android-imports--dyn-syms nm stub t)))))))
            (setq unknown (nreverse unknown))
            (let ((unresolved nil))
              (maphash (lambda (sym _v)
                         (unless (gethash sym provided)
                           (push sym unresolved)))
                       imports)
              (setq unresolved (sort unresolved #'string<))
              (let ((ppath (expand-file-name pending-rel repo)))
                (if write-pending
                    (let* ((source (if providers-dir
                                       (format "the libraries pulled off the delivery device (%s)" providers-dir)
                                     (format "the API %s stub libraries" api)))
                           (header (concat "# Names the Android `libemacs.so` imports that no library in the process\n"
                                           (format "# provides, read against %s.  Written by\n" source)
                                           "# `tools/check-android-imports.el --write-pending` (docs/status.md\n"
                                           "# 4.707/4.749, PORTING.md P-300).  One symbol per line, `nm` spelling.  An\n"
                                           "# entry disappears when the arm that defines it is transcribed for this\n"
                                           "# target; a NEW symbol here is a defect (a misspelling, a missing\n"
                                           "# #[no_mangle], or a header mirror hard-coding another platform's symbol).\n"
                                           "# A non-empty file means the library cannot be dlopen'ed.\n")))
                      (std-fs-write-string ppath (concat header (mapconcat #'identity unresolved "\n") "\n") t)
                      (princ (format "wrote %s: %d unresolved import(s)\n"
                                     (file-relative-name ppath repo) (length unresolved))))
                  (let* ((pending (when (file-regular-p ppath)
                                    (cl-remove-if (lambda (l) (or (string-empty-p l) (string-prefix-p "#" l)))
                                                  (mapcar #'string-trim (split-string (std-fs-read-string ppath) "\n")))))
                         (new (cl-remove-if (lambda (s) (member s pending)) unresolved))
                         (stale (sort (cl-remove-if (lambda (s) (member s unresolved)) (copy-sequence pending)) #'string<)))
                    (if json-out
                        (let ((doc (make-hash-table :test 'equal)))
                          (puthash "unresolved" (vconcat unresolved) doc)
                          (puthash "new" (vconcat new) doc)
                          (puthash "stale" (vconcat stale) doc)
                          (puthash "imports" (hash-table-count imports) doc)
                          (puthash "unknown_needed" (vconcat unknown) doc)
                          (princ (concat (json-serialize doc) "\n"))
                          (when (or new unknown) (kill-emacs 1)))
                      (when unknown
                        (princ (format "check-android-imports: DT_NEEDED without %s, so its symbols cannot be checked: %s\n"
                                       (if providers-dir "a provider file" "a stub library")
                                       (mapconcat #'identity unknown " ")))
                        (kill-emacs 1))
                      (when stale
                        (princ (format "check-android-imports: %d ratchet entr%s are stale (now provided): %s%s\n"
                                       (length stale) (if (= (length stale) 1) "y" "ies")
                                       (mapconcat #'identity (cl-subseq stale 0 (min 8 (length stale))) " ")
                                       (if (> (length stale) 8) " …" ""))))
                      (when new
                        (princ (format "check-android-imports: %d NEW import(s) that no library provides:\n" (length new)))
                        (dolist (name (cl-subseq new 0 (min 40 (length new))))
                          (let ((who (sort (copy-sequence (gethash name origins)) #'string<)))
                            (princ (format "  - %-38s searched: %s\n" name
                                           (if who (mapconcat #'identity who ", ") "nothing in DT_NEEDED")))
                            (let ((where (check-android-imports--port-def repo name)))
                              (unless (string-empty-p where)
                                (princ (format "    %s\n" where))))))
                        (when (> (length new) 40)
                          (princ (format "  … %d more\n" (- (length new) 40))))
                        (princ "  A new entry is either an arm that is not transcribed for this target (then run\n  `--write-pending` after reading the list) or a defect in the referring unit.\n")
                        (kill-emacs 1))
                      (when unresolved
                        (let ((written nil))
                          (dolist (n unresolved)
                            (let ((w (check-android-imports--port-def repo n)))
                              (unless (string-empty-p w)
                                (push (cons n w) written))))
                          (setq written (nreverse written))
                          (when written
                            (princ (format "check-android-imports: %d unresolved name(s) the port defines but does not export:\n"
                                           (length written)))
                            (dolist (kv (cl-subseq written 0 (min 20 (length written))))
                              (princ (format "  - %-38s %s\n" (car kv) (cdr kv)))))))
                      (let ((binding (if eager
                                         (concat "eager (-z now)" (if unresolved ": the library will not load" ""))
                                       (concat "lazy (bionic default): it loads"
                                               (if unresolved ", and a call to a missing name faults" ""))))
                            (tail (if (and unresolved eager) "; the library cannot be dlopen'ed until that list is empty" ""))
                            (where (if providers-dir
                                       (format "the providers in %s" providers-dir)
                                     (format "the API %s stub libraries" api))))
                        (princ (format "check-android-imports: %d import(s); %d unresolved (0 new) against %s; binding %s%s\n"
                                       (hash-table-count imports) (length unresolved) where binding tail))))))))))))))

(provide 'check-android-imports)
;;; check-android-imports.el ends here
