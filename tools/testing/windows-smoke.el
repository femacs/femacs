;;; windows-smoke.el --- Standalone runtime acceptance on Windows -*- lexical-binding: t; -*-

(require 'std/proc)

(unless (and (equal (convert-standard-filename "/cygdrive/C/测试/a?b") "C:/测试/a!b")
             (equal (convert-standard-filename "D:/x:y") "D:/x!y"))
  (error "Drive prefix or filename conversion failed"))

(let ((directory (make-temp-file "femacs 测试 " t)))
  (unwind-protect
      (let* ((default-directory (file-name-as-directory directory))
             (file (expand-file-name "文本 sample.txt"))
             (text "你好 FEmacs")
             (sum (byte-compile
                   (lambda (n)
                     (let ((i 0) (total 0))
                       (while (< i n)
                         (setq total (+ total i) i (1+ i)))
                       total)))))
        (unless (and (w32-long-file-name directory)
                     (file-equal-p directory (file-truename directory)))
          (error "Temporary directory truename lost its identity"))
        (let ((coding-system-for-write 'utf-8-unix))
          (write-region text nil file nil 'silent)
          (write-region "cwd-ok" nil "cwd.txt" nil 'silent))
        (unless (member (file-name-nondirectory file) (directory-files directory))
          (error "Directory enumeration lost the Unicode filename"))
        (with-temp-buffer
          (insert-file-contents file)
          (unless (equal (buffer-string) text)
            (error "Unicode file round trip failed")))
        (let ((status
               (with-temp-buffer
                 (let ((code (call-process "cmd.exe" nil t nil "/d" "/c" "type cwd.txt")))
                   (list code (string-trim (buffer-string)))))))
          (unless (equal status '(0 "cwd-ok"))
            (error "call-process failed: %S" status)))
        (let ((result (std-proc-run "cmd.exe" '("/d" "/c" "type cwd.txt")
                                    (list (list "cwd" default-directory)
                                          (list "timeout-ms" 5000)))))
          (unless (and (gethash "ok" result)
                       (equal (string-trim (gethash "stdout" result)) "cwd-ok"))
            (error "std-proc-run failed: %S" result)))
        (unless (= (funcall sum 10000) 49995000)
          (error "Bytecode/JIT loop returned an unexpected result"))
        (princ (format "Windows runtime smoke passed (FEMACS_JIT=%s)\n"
                       (getenv "FEMACS_JIT"))))
    (delete-directory directory t)))
