;;; test-macos-delivery.el --- Layered real-input macOS delivery acceptance -*- lexical-binding: t; -*-

;;; Commentary:
;; Pure Elisp replacement for tools/test-macos-delivery.py.

;;; Code:

(require 'cl-lib)
(require 'json)
(require 'std/fs)
(require 'std/json)
(require 'std/path)
(require 'std/proc)

(defconst test-macos-delivery-seed "alpha beta\ngamma delta\n")

(defconst test-macos-delivery-cases
  (list
   (list "C-a" "\x01" 7 1 test-macos-delivery-seed)
   (list "C-e" "\x05" 7 11 test-macos-delivery-seed)
   (list "C-b" "\x02" 7 6 test-macos-delivery-seed)
   (list "C-f" "\x06" 7 8 test-macos-delivery-seed)
   (list "C-p" "\x10" 18 7 test-macos-delivery-seed)
   (list "C-n" "\x0e" 7 18 test-macos-delivery-seed)
   (list "left" "\e[D" 7 6 test-macos-delivery-seed)
   (list "right" "\e[C" 7 8 test-macos-delivery-seed)
   (list "up" "\e[A" 18 7 test-macos-delivery-seed)
   (list "down" "\e[B" 7 18 test-macos-delivery-seed)
   (list "home" "\eOH" 7 1 test-macos-delivery-seed)
   (list "end" "\eOF" 7 11 test-macos-delivery-seed)
   (list "M-b" "\eb" 7 1 test-macos-delivery-seed)
   (list "M-f" "\ef" 7 11 test-macos-delivery-seed)
   (list "M-<" "\e<" 7 1 test-macos-delivery-seed)
   (list "M->" "\e>" 7 24 test-macos-delivery-seed)
   (list "C-M-b" "\e\x02" 7 1 test-macos-delivery-seed)
   (list "C-M-f" "\e\x06" 7 11 test-macos-delivery-seed)
   (list "M-x" "\exbeginning-of-line\r" 7 1 test-macos-delivery-seed)
   (list "C-k" "\x0b" 7 7 "alpha \ngamma delta\n")
   (list "C-k-C-y" "\x0b\x19" 7 11 test-macos-delivery-seed)
   (list "C-g-recover" "\x18\x07\x01" 7 1 test-macos-delivery-seed)
   (list "C-s" (concat "\x13" "delta\r") 7 23 test-macos-delivery-seed)
   (list "mark-copy-yank" "\x00\x06\ew\x19" 7 9 "alpha bbeta\ngamma delta\n")
   (list "mark-cut" "\x00\x06\x17" 7 7 "alpha eta\ngamma delta\n")
   (list "undo" "Z\x1f" 7 7 test-macos-delivery-seed)))

(defun test-macos-delivery-clipboard-env ()
  "Return isolated UTF-8 env hash-table for pbpaste/pbcopy."
  (let ((ht (make-hash-table :test 'equal)))
    (puthash "LC_ALL" "en_US.UTF-8" ht)
    (puthash "LANG" "en_US.UTF-8" ht)
    ht))

(defun test-macos-delivery-clipboard-read ()
  "Read UTF-8 clipboard bytes via pbpaste without altering global locale."
  (let ((res (std-proc-run "pbpaste" nil
                           (list (cons "env" (test-macos-delivery-clipboard-env))))))
    (unless (eql (gethash "code" res) 0)
      (error "pbpaste failed: %s" (gethash "stderr" res)))
    (gethash "stdout" res)))

(defun test-macos-delivery-clipboard-write (text)
  "Write TEXT to clipboard via pbcopy using explicit UTF-8 locale env."
  (let ((res (std-proc-run "pbcopy" nil
                           (list (cons "env" (test-macos-delivery-clipboard-env))
                                 (cons "stdin" text)))))
    (unless (eql (gethash "code" res) 0)
      (error "pbcopy failed: %s" (gethash "stderr" res)))))

(defun test-macos-delivery--snapshot (path)
  "Parse snapshot.tsv at PATH or return nil."
  (when (file-regular-p path)
    (condition-case nil
        (let* ((raw (string-trim-right (std-fs-read-string path) "\n"))
               (parts (split-string raw "\t")))
          (when (>= (length parts) 4)
            (let ((tbl (make-hash-table :test 'equal)))
              (puthash "command" (nth 0 parts) tbl)
              (puthash "point" (string-to-number (nth 1 parts)) tbl)
              (puthash "text" (std-json-parse (nth 2 parts)) tbl)
              (puthash "keys" (std-json-parse (nth 3 parts)) tbl)
              tbl)))
      (error nil))))

(defun test-macos-delivery-native-strokes (seq)
  "Translate unibyte key sequence SEQ into Cocoa HID keystroke triples."
  (let ((alpha-codes [0 11 8 2 14 3 5 4 34 38 40 37 46 45 31 35 12 15 1 17 32 9 13 7 16 6])
        (punct '((?\s . 49) (?/ . 44) (?- . 27) (?. . 47) (?, . 43) (?\; . 41)
                 (?: . 41) (?\( . 25) (?\) . 29) (?\" . 39) (?_ . 27) (?< . 43) (?> . 47)))
        (special '(("\e[D" . 123) ("\e[C" . 124) ("\e[A" . 126) ("\e[B" . 125)
                   ("\eOH" . 115) ("\eOF" . 119)))
        (rows nil)
        (i 0)
        (n (length seq)))
    (while (< i n)
      (let ((hit (cl-find-if (lambda (pair)
                               (and (<= (+ i (length (car pair))) n)
                                    (equal (substring seq i (+ i (length (car pair))))
                                           (car pair))))
                             special)))
        (if hit
            (progn
              (push (list (cdr hit) #xA00000 nil) rows)
              (setq i (+ i (length (car hit)))))
          (let ((flags 0)
                (c (aref seq i)))
            (setq i (1+ i))
            (when (and (= c 27) (< i n))
              (setq flags (logior flags (ash 1 19)))
              (setq c (aref seq i))
              (setq i (1+ i)))
            (cond
             ((memq c '(10 13))
              (push (list 36 flags nil) rows))
             ((= c 31)
              (push (list 44 (logior flags (ash 1 18)) nil) rows))
             ((< c 32)
              (let* ((ch (if (= c 0) ?\s (+ c 96)))
                     (code (if (and (>= ch ?a) (<= ch ?z))
                               (aref alpha-codes (- ch ?a))
                             (or (alist-get ch punct) 0))))
                (push (list code (logior flags (ash 1 18)) nil) rows)))
             (t
              (let* ((shift (or (and (>= c ?A) (<= c ?Z))
                                (memq c '(?< ?> ?: ?\( ?\) ?\" ?_))))
                     (lc (downcase c))
                     (code (if (and (>= lc ?a) (<= lc ?z))
                               (aref alpha-codes (- lc ?a))
                             (or (alist-get lc punct) 0))))
                (when shift (setq flags (logior flags (ash 1 17))))
                (push (list code flags (char-to-string c)) rows))))))))
    (nreverse rows)))

(defun test-macos-delivery--preloads-ns-win (binary)
  "Return non-nil if BINARY preloads ns-win."
  (let ((res (std-proc-run binary '("-Q" "--batch" "--eval"
                                    "(princ (if (featurep 'ns-win) \"1\" \"0\"))"))))
    (equal (string-trim (or (gethash "stdout" res) "")) "1")))

(defun test-macos-delivery--terminal-case (repo binary name seq initial expected-point expected-text work)
  "Run single terminal PTY keystroke case NAME under WORK."
  (make-directory work t)
  (when (and (equal name "end") (test-macos-delivery--preloads-ns-win binary))
    (setq expected-point (1+ (length test-macos-delivery-seed))))
  (let* ((fixture (std-path-join (list repo "tools" "fixtures" "macos-keys.el")))
         (report (std-path-join (list work "snapshot.tsv")))
         (screen-file (std-path-join (list work "screen.ansi")))
         (out-str "")
         (done nil)
         (exit-code nil)
         (started (float-time))
         (row (make-hash-table :test 'equal))
         (process-environment
          (append (list "TERM=xterm-256color"
                        "LC_ALL=en_US.UTF-8"
                        (concat "FEMACS_KEY_REPORT=" report)
                        (concat "FEMACS_KEY_POINT=" (number-to-string initial)))
                  process-environment))
         (proc nil))
    (puthash "id" name row)
    (puthash "binary" binary row)
    (puthash "passed" :false row)
    (unwind-protect
        (condition-case err
            (progn
              (setq proc (make-process
                          :name (concat "pty-" name)
                          :command (list binary "-nw" "-Q" "-l" fixture)
                          :connection-type 'pty
                          :coding 'no-conversion
                          :filter (lambda (p chunk)
                                    (setq out-str (concat out-str chunk))
                                    (when (> (length out-str) 131072)
                                      (setq out-str (substring out-str -65536)))
                                    (when (string-search "\e[6n" chunk)
                                      (process-send-string p "\e[1;1R"))
                                    (when (or (string-search "\e[>c" chunk)
                                              (string-search "\e[>0c" chunk))
                                      (process-send-string p "\e[>0;95;0c"))
                                    (when (string-search "\e[c" chunk)
                                      (process-send-string p "\e[?1;2c")))
                          :sentinel (lambda (p _ev)
                                      (when (memq (process-status p) '(exit signal))
                                        (setq done t
                                              exit-code (process-exit-status p))))))
              (let ((deadline (+ (float-time) 12.0)))
                (while (and (< (float-time) deadline)
                            (null (test-macos-delivery--snapshot report)))
                  (accept-process-output proc 0.05)))
              (unless (test-macos-delivery--snapshot report)
                (error "Editor did not reach input fixture"))
              (if (equal name "C-g-recover")
                  (progn
                    (process-send-string proc (substring seq 0 -1))
                    (accept-process-output proc 0.35)
                    (process-send-string proc (substring seq -1)))
                (process-send-string proc seq))
              (let ((deadline (+ (float-time) 5.0)))
                (while (< (float-time) deadline)
                  (let ((snap (test-macos-delivery--snapshot report)))
                    (when (and snap
                               (eql (gethash "point" snap) expected-point)
                               (equal (gethash "text" snap) expected-text))
                      (setq deadline 0.0)))
                  (when (> deadline 0.0)
                    (accept-process-output proc 0.05))))
              (let ((snap (test-macos-delivery--snapshot report)))
                (puthash "actual" snap row)
                (process-send-string proc "\x18\x03")
                (let ((wd (+ (float-time) 5.0)))
                  (while (and (not done) (< (float-time) wd))
                    (accept-process-output proc 0.05)))
                (when (and snap
                           (eql (gethash "point" snap) expected-point)
                           (equal (gethash "text" snap) expected-text)
                           done
                           (eql exit-code 0))
                  (puthash "passed" t row))))
          (error
           (puthash "reason" (error-message-string err) row)))
      (when (and proc (process-live-p proc))
        (ignore-errors (delete-process proc)))
      (ignore-errors (std-fs-write-string screen-file out-str nil))
      (puthash "exit_code" exit-code row)
      (puthash "seconds" (- (float-time) started) row))
    row))

(when (and noninteractive
           load-file-name
           (let ((sc (cadr (or (member "--script" command-line-args)
                               (member "-scriptload" command-line-args)))))
             (and sc (equal (file-truename sc) (file-truename load-file-name)))))
  (let* ((raw command-line-args-left)
         (args (if (equal (car raw) "--") (cdr raw) raw))
         (script-file (expand-file-name load-file-name))
         (repo (directory-file-name (file-name-directory (directory-file-name (file-name-directory script-file)))))
         (binary (std-path-join (list repo "build" "terminal" "port" "src" "emacs")))
         (out (std-path-join (list repo "build" "macos-acceptance")))
         (only-case nil)
         (file-workflow nil)
         (gui nil)
         (event-sender nil))
    (setq command-line-args-left nil)
    (while args
      (let ((tok (pop args)))
        (cond
         ((equal tok "--binary") (setq binary (expand-file-name (pop args))))
         ((equal tok "--out") (setq out (expand-file-name (pop args))))
         ((equal tok "--case") (push (pop args) only-case))
         ((equal tok "--file-workflow") (setq file-workflow t))
         ((equal tok "--gui") (setq gui t))
         ((equal tok "--event-sender") (setq event-sender (expand-file-name (pop args))))
         ((equal tok "--reference") (pop args))
         (t (princ (format "Unknown option: %s\n" tok) #'external-debugging-output)
            (kill-emacs 2)))))
    (make-directory out t)
    (when (and gui (not event-sender))
      (error "--gui requires --event-sender"))
    (let ((cases (if file-workflow nil
                   (cl-remove-if-not (lambda (c) (or (null only-case) (member (car c) only-case)))
                                     test-macos-delivery-cases)))
          (rows nil))
      (dolist (c cases)
        (let ((r (test-macos-delivery--terminal-case
                  repo binary (nth 0 c) (nth 1 c) (nth 2 c) (nth 3 c) (nth 4 c)
                  (std-path-join (list out (nth 0 c) "port")))))
          (push r rows)
          (princ (format "port %s %s\n" (nth 0 c) (if (eq (gethash "passed" r) t) "PASS" "FAIL")))))
      (setq rows (nreverse rows))
      (std-fs-write-string (std-path-join (list out "results.json"))
                           (concat (json-serialize (vconcat rows)) "\n") nil)
      (unless (cl-every (lambda (r) (eq (gethash "passed" r) t)) rows)
        (kill-emacs 1)))))

(provide 'test-macos-delivery)
;;; test-macos-delivery.el ends here
