;;; check-android-constants.el --- Compare port mirror constants vs Android NDK -*- lexical-binding: t; -*-

;;; Commentary:
;; Pure Elisp replacement for tools/check-android-constants.py.

;;; Code:

(require 'cl-lib)
(require 'std/fs)
(require 'std/json)
(require 'std/path)
(require 'std/proc)

(defconst check-android-constants--headers
  '("fcntl.h" "unistd.h" "signal.h" "errno.h" "stdio.h" "string.h" "stdlib.h"
    "sys/stat.h" "sys/types.h" "sys/socket.h" "sys/ioctl.h" "sys/mman.h"
    "sys/wait.h" "sys/resource.h" "sys/time.h" "time.h" "dirent.h" "termios.h"
    "pwd.h" "grp.h" "limits.h" "poll.h"))

(defconst check-android-constants--file-flags
  '("O_RDONLY" "O_WRONLY" "O_RDWR" "O_ACCMODE" "O_CREAT" "O_TRUNC"
    "O_EXCL" "O_APPEND" "O_NONBLOCK" "O_CLOEXEC" "O_DIRECTORY"
    "O_NOFOLLOW" "O_SYNC" "O_DIRECT" "O_DSYNC" "O_EXEC" "O_SEARCH"
    "O_NOATIME" "O_NOCTTY" "O_RSYNC" "O_NDELAY" "F_DUPFD_CLOEXEC"
    "F_DUPFD" "F_GETFD" "F_SETFD" "F_GETFL" "F_SETFL" "FD_CLOEXEC"
    "AT_FDCWD" "AT_SYMLINK_NOFOLLOW" "AT_REMOVEDIR"
    "AT_SYMLINK_FOLLOW" "AT_EACCESS" "AT_NO_AUTOMOUNT"))

(defun check-android-constants--u64-to-i64 (val)
  "Convert unsigned 64-bit integer VAL into signed 64-bit integer."
  (if (>= val #x8000000000000000) (- val #x10000000000000000) val))

(defun check-android-constants--llvm-flag-values (text)
  "Parse @femacs_flag_* integer constants from little-endian LLVM IR TEXT."
  (let ((case-fold-search nil)
        (values (make-hash-table :test 'equal)))
    (unless (string-match-p "^target datalayout = \"e-" text)
      (error "File-flag measurement requires little-endian target data"))
    (dolist (line (split-string text "\n"))
      (when (string-match "^@femacs_flag_\\([A-Za-z0-9_]+\\)[ \t]*=.*\\_<constant[ \t]+\\(.*\\)" line)
        (let ((name (match-string 1 line))
              (val-s (match-string 2 line)))
          (when (or (not (member name check-android-constants--file-flags))
                    (gethash name values))
            (error "Unexpected or duplicate file flag: %s" name))
          (cond
           ((string-match "\\`i64[ \t]+\\(-?[0-9]+\\)\\(?:,\\|\\'\\)" val-s)
            (puthash name (string-to-number (match-string 1 val-s)) values))
           ((string-match "\\`\\[8 x i8\\][ \t]+\\(zeroinitializer\\|c\"\\(\\(?:\\\\[0-9A-Fa-f][0-9A-Fa-f]\\|[^\"\\\\]\\)*\\)\"\\)" val-s)
            (let ((kind (match-string 1 val-s))
                  (lit (match-string 2 val-s))
                  (bytes nil))
              (if (equal kind "zeroinitializer")
                  (setq bytes (make-list 8 0))
                (let ((i 0) (n (length lit)))
                  (while (< i n)
                    (if (= (aref lit i) ?\\)
                        (progn
                          (push (string-to-number (substring lit (1+ i) (+ i 3)) 16) bytes)
                          (setq i (+ i 3)))
                      (push (aref lit i) bytes)
                      (setq i (1+ i))))
                  (setq bytes (nreverse bytes))))
              (unless (= (length bytes) 8)
                (error "File-flag integer has wrong width"))
              (let ((uval 0) (shift 0))
                (dolist (b bytes)
                  (setq uval (+ uval (ash b shift)) shift (+ shift 8)))
                (puthash name (check-android-constants--u64-to-i64 uval) values))))
           (t (error "Unrecognized file-flag data: %s" val-s))))))
    (unless (= (hash-table-count values) (length check-android-constants--file-flags))
      (error "Incomplete mandatory file-flag family"))
    values))

(defun check-android-constants--eval-expr (s)
  "Safely parse integer expression S (`0x...`, `0o...`, decimal, `-...`) or nil."
  (let ((tr (string-trim s))
        (case-fold-search nil))
    (cond
     ((string-match "\\`\\(-?\\)0[xX]\\([0-9a-fA-F]+\\)\\'" tr)
      (let ((v (string-to-number (match-string 2 tr) 16)))
        (if (equal (match-string 1 tr) "-") (- v) v)))
     ((string-match "\\`\\(-?\\)0[oO]\\([0-7]+\\)\\'" tr)
      (let ((v (string-to-number (match-string 2 tr) 8)))
        (if (equal (match-string 1 tr) "-") (- v) v)))
     ((string-match "\\`[-+]?[0-9]+\\'" tr)
      (string-to-number tr))
     (t nil))))

(defun check-android-constants--measure-flags (repo cc)
  "Compile C & Rust file-flag IR under REPO using CC and compare values."
  (let* ((base (std-path-join (list repo "build" "android-constant-measurements")))
         (_ (std-fs-mkdir-p base))
         (out (std-path-join (list base (format "run-%d-%06x" (emacs-pid) (random #x1000000)))))
         (_ (std-fs-mkdir-p out))
         (c-src (concat "#include <fcntl.h>\n"
                        "#ifndef O_EXEC\n#define O_EXEC O_RDONLY\n#endif\n"
                        "#ifndef O_SEARCH\n#define O_SEARCH O_RDONLY\n#endif\n"
                        (mapconcat (lambda (n) (format "const long femacs_flag_%s = (long)(%s);\n" n n))
                                   check-android-constants--file-flags "")))
         (fcntl-in (std-path-join (list repo "crates" "lisp-vm" "src" "ported" "lib" "include" "fcntl.in.rs")))
         (rust-src (concat "#![allow(dead_code,non_camel_case_types,unused_imports,unused_unsafe,unsafe_op_in_unsafe_fn)]\n"
                           "use core::ffi::*;\n"
                           (format "include!(%s);\n" (std-json-stringify fcntl-in))
                           (mapconcat (lambda (n) (format "#[used] #[unsafe(no_mangle)] pub static femacs_flag_%s: i64 = %s as i64;\n" n n))
                                      check-android-constants--file-flags "")))
         (c-path (std-path-join (list out "flags.c")))
         (r-path (std-path-join (list out "flags.rs")))
         (c-ll (std-path-join (list out "c.ll")))
         (r-ll (std-path-join (list out "rust.ll")))
         (record (make-hash-table :test 'equal))
         (cmds nil))
    (std-fs-write-string c-path c-src t)
    (std-fs-write-string r-path rust-src t)
    (puthash "schema" "femacs-android-file-flags-v1" record)
    (puthash "passed" :false record)
    (unwind-protect
        (progn
          (dolist (spec (list (list "c" cc (list "--target=aarch64-linux-android21" "-S" "-emit-llvm" "-x" "c" c-path "-o" c-ll))
                              (list "rust" "rustc" (list "--crate-name" "android_file_flags" "--edition=2024" "--crate-type" "lib"
                                                         "--target" "aarch64-linux-android" "--cfg" "feature=\"have_android\""
                                                         "--emit=llvm-ir" r-path "-o" r-ll))))
            (let* ((lbl (nth 0 spec))
                   (res (std-proc-run (nth 1 spec) (nth 2 spec) (list (list "cwd" repo))))
                   (code (or (gethash "code" res) 1))
                   (cmd-rec (make-hash-table :test 'equal)))
              (std-fs-write-string (std-path-join (list out (concat lbl ".stdout"))) (or (gethash "stdout" res) "") t)
              (std-fs-write-string (std-path-join (list out (concat lbl ".stderr"))) (or (gethash "stderr" res) "") t)
              (puthash "tool" lbl cmd-rec)
              (puthash "exit_code" code cmd-rec)
              (push cmd-rec cmds)
              (when (/= code 0)
                (error "%s file-flag compiler failed; see %s" lbl out))))
          (let* ((c-vals (check-android-constants--llvm-flag-values (std-fs-read-string c-ll)))
                 (r-vals (check-android-constants--llvm-flag-values (std-fs-read-string r-ll)))
                 (mismatches (make-hash-table :test 'equal)))
            (dolist (n check-android-constants--file-flags)
              (unless (equal (gethash n c-vals) (gethash n r-vals))
                (let ((mm (make-hash-table :test 'equal)))
                  (puthash "c" (gethash n c-vals) mm)
                  (puthash "rust" (gethash n r-vals) mm)
                  (puthash n mm mismatches))))
            (puthash "c_values" c-vals record)
            (puthash "rust_values" r-vals record)
            (puthash "mismatches" mismatches record)
            (puthash "passed" (if (= (hash-table-count mismatches) 0) t :false) record)
            (princ (format "mandatory file flags: %d measured, %d mismatches; evidence %s\n"
                           (length check-android-constants--file-flags)
                           (hash-table-count mismatches)
                           (file-relative-name out repo)))
            (= (hash-table-count mismatches) 0)))
      (puthash "commands" (vconcat (nreverse cmds)) record)
      (std-fs-write-string (std-path-join (list out "receipt.json"))
                           (concat (json-serialize record) "\n") t))))

(defun check-android-constants--find-cc (explicit)
  "Locate NDK clang from EXPLICIT or ~/Library/Android/sdk/ndk."
  (or explicit
      (let* ((sdk (expand-file-name "~/Library/Android/sdk"))
             (cands (when (file-directory-p sdk)
                      (sort (std-fs-glob sdk "ndk/*/toolchains/llvm/prebuilt/*/bin/clang") #'string<))))
        (if cands (car (last cands))
          (princ "check-android-constants: no NDK clang found; pass --ndk CC\n" #'external-debugging-output)
          (kill-emacs 1)))))

(when (and noninteractive
           load-file-name
           (let ((sc (cadr (or (member "--script" command-line-args)
                               (member "-scriptload" command-line-args)))))
             (and sc (equal (file-truename sc) (file-truename load-file-name)))))
  (let* ((raw command-line-args-left)
         (args (if (equal (car raw) "--") (cdr raw) raw))
         (script-file (expand-file-name load-file-name))
         (repo (directory-file-name (file-name-directory (directory-file-name (file-name-directory script-file)))))
         (ndk nil)
         (flags-only nil)
         (case-fold-search nil))
    (setq command-line-args-left nil)
    (while args
      (let ((tok (pop args)))
        (cond
         ((equal tok "--ndk") (setq ndk (pop args)))
         ((equal tok "--file-flags-only") (setq flags-only t))
         (t (princ (format "unknown option: %s\n" tok) #'external-debugging-output)
            (kill-emacs 2)))))
    (let* ((cc (check-android-constants--find-cc ndk))
           (flags-ok (check-android-constants--measure-flags repo cc)))
      (if flags-only
          (unless flags-ok (kill-emacs 1))
        (let ((prelude (concat (mapconcat (lambda (h) (format "#include <%s>" h))
                                          check-android-constants--headers "\n")
                               "\n"))
              (consts (make-hash-table :test 'equal))
              (compared 0)
              (bad nil))
          (dolist (dir '("crates/lisp-vm/src/ported/lib/include" "crates/lisp-vm/src/ported/src/include"))
            (let ((dp (std-path-join (list repo dir))))
              (when (file-directory-p dp)
                (dolist (p (sort (std-fs-glob dp "*.rs") #'string<))
                  (let ((text (std-fs-read-string p))
                        (bname (file-name-nondirectory p))
                        (pos 0))
                    (while (string-match "pub const \\([A-Za-z0-9_]+\\): \\(?:c_int\\|c_long\\|c_uint\\|c_ulong\\) = \\([^;]+\\);" text pos)
                      (let* ((name (match-string 1 text))
                             (expr (string-trim (match-string 2 text)))
                             (entry (cons bname expr))
                             (lst (gethash name consts)))
                        (unless (member entry lst)
                          (puthash name (cons entry lst) consts)))
                      (setq pos (match-end 0))))))))
          (let ((names nil))
            (maphash (lambda (k _v) (push k names)) consts)
            (dolist (name (sort names #'string<))
              (let ((sites (gethash name consts)))
                (when (= (length sites) 1)
                  (let* ((res (std-proc-run cc (list "--target=aarch64-linux-android24" "-E" "-P" "-x" "c" "-")
                                            (list (list "stdin" (concat prelude name "\n")))))
                         (lines (cl-remove-if (lambda (l) (or (string-empty-p l) (string-prefix-p "#" l)))
                                              (mapcar #'string-trim (split-string (or (gethash "stdout" res) "") "\n"))))
                         (last-line (car (last lines)))
                         (target (when (and last-line (string-match-p "\\`[-+]?\\(?:0[xX][0-9a-fA-F]+\\|[0-9]+\\)\\'" last-line))
                                   (if (string-match "\\`\\([+-]?\\)0[xX]\\([0-9a-fA-F]+\\)\\'" last-line)
                                       (let ((v (string-to-number (match-string 2 last-line) 16)))
                                         (if (equal (match-string 1 last-line) "-") (- v) v))
                                     (string-to-number last-line)))))
                    (when target
                      (setq compared (1+ compared))
                      (let* ((site (car sites))
                             (port (check-android-constants--eval-expr (cdr site))))
                        (when (and port (/= port target))
                          (push (list name port target (car site) (cdr site)) bad)))))))))
          (dolist (row (nreverse bad))
            (princ (format "%-28s port=%-12s target=%-12s %s  (%s)\n"
                           (nth 0 row) (nth 1 row) (nth 2 row) (nth 3 row) (nth 4 row))))
          (princ (format "check-android-constants: %d constant(s) compared, %d mismatch(es)\n"
                         compared (length bad)))
          (when (or bad (not flags-ok))
            (kill-emacs 1)))))))

(provide 'check-android-constants)
;;; check-android-constants.el ends here
