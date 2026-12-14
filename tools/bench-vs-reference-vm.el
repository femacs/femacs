;;; bench-vs-reference-vm.el --- Unified multi-engine VM/GC/JIT superiority gate -*- lexical-binding: t; -*-

;;; Commentary:
;; Compares editor binary (`femacs`), standalone No-GIL CLI (`elisp`), and host
;; reference binary across interpreted, 0-GC, bytecode (JIT=1 and JIT=0),
;; GC telemetry, and 4-core No-GIL parallel scaling workloads.
;; Strictly uses core Elisp only so either `femacs` or `elisp` can execute it.
;; Pass --workloads-only to run the workload comparisons and JIT cache
;; regression without the original VM microbenchmarks and No-GIL gate.
;; Pass --jit-only to compare automatic JIT and bytecode using only elisp.

;;; Code:

(require 'cl-lib)
(require 'json)

(defun p4-bvr--die (fmt &rest args)
  (princ (concat "FAIL(A13/A14): " (apply #'format fmt args) "\n") #'external-debugging-output)
  (kill-emacs 1))

(defun p4-bvr--median (nums)
  (let* ((sorted (sort (copy-sequence nums) #'<))
         (n (length sorted)))
    (if (= n 0) 0.0 (float (nth (/ n 2) sorted)))))

(defun p4-bvr--clean-env (overrides)
  (let ((drop-prefixes '("EMACSLOADPATH=" "EMACSDATA=" "EMACSDOC=" "EMACSPATH="
                         "FEMACS_JIT" "LISP_CACHE_DIR=" "LISP_NO_AUTO_WARM="
                         "LISP_CONCURRENCY=" "LC_ALL=")))
    (append
     overrides
     (cl-remove-if
      (lambda (entry)
        (cl-some (lambda (p) (string-prefix-p p entry)) drop-prefixes))
      process-environment))))

(defun p4-bvr--parse-stdout-metrics (txt)
  "Extract BENCH_MS, BENCH_RESULT, GC_STAT, and JIT_STAT from STDOUT."
  (let ((bench-ms nil)
        (res nil)
        (gc-pl nil)
        (jit-pl nil))
    (when (string-match "BENCH_MS=\\([0-9.]+\\)" txt)
      (setq bench-ms (string-to-number (match-string 1 txt))))
    (when (string-match "BENCH_RESULT=\\([^\n]+\\)" txt)
      (setq res (read (match-string 1 txt))))
    (when (string-match "GC_STAT=\\(([^\n]+)\\)" txt)
      (setq gc-pl (read (match-string 1 txt))))
    (when (string-match "JIT_STAT=\\(([^\n]+)\\)" txt)
      (setq jit-pl (read (match-string 1 txt))))
    (list :bench-ms bench-ms :result res :gc gc-pl :jit jit-pl)))

(defun p4-bvr--run (binary env-ov args)
  "Invoke BINARY with ENV-OV and ARGS.  Return plist (:rc :wall-ms :stdout :bench-ms :result :gc :jit)."
  (with-temp-buffer
    (let* ((process-environment (p4-bvr--clean-env env-ov))
           (t0 (float-time))
           (rc (apply #'call-process binary nil (current-buffer) nil args))
           (wall-ms (* (- (float-time) t0) 1000.0))
           (txt (buffer-string))
           (parsed (p4-bvr--parse-stdout-metrics txt)))
      (list :rc rc
            :wall-ms wall-ms
            :stdout txt
            :bench-ms (plist-get parsed :bench-ms)
            :result (plist-get parsed :result)
            :gc (plist-get parsed :gc)
            :jit (plist-get parsed :jit)))))

(defun p4-bvr--run-supervised (elisp-bin binary env-ov args)
  "Invoke BINARY via `ELISP-BIN exec supervise --direct-wait' to collect wait4 CPU and wall timing."
  (with-temp-buffer
    (let* ((process-environment (p4-bvr--clean-env env-ov))
           (sup-args (append (list "exec" "supervise" "--direct-wait" "--timeout-ms" "0" "--" binary) args))
           (rc (apply #'call-process elisp-bin nil (current-buffer) nil sup-args))
           (raw (buffer-string)))
      (unless (eql rc 0)
        (p4-bvr--die "supervisor failed (rc=%S) invoking %s\noutput:\n%s" rc binary raw))
      (let* ((rec (json-read-from-string raw))
             (child-rc (cdr (assq 'exit_code rec)))
             (elapsed-us (cdr (assq 'elapsed_us rec)))
             (cpu-us (cdr (assq 'cpu_us rec)))
             (txt (or (cdr (assq 'stdout rec)) ""))
             (parsed (p4-bvr--parse-stdout-metrics txt)))
        (unless (and (integerp child-rc) (numberp elapsed-us) (numberp cpu-us))
          (p4-bvr--die "missing exit_code/elapsed_us/cpu_us from supervisor receipt:\n%s" raw))
        (list :rc child-rc
              :wall-ms (/ (float elapsed-us) 1000.0)
              :cpu-ms (/ (float cpu-us) 1000.0)
              :stdout txt
              :bench-ms (plist-get parsed :bench-ms)
              :result (plist-get parsed :result)
              :gc (plist-get parsed :gc)
              :jit (plist-get parsed :jit))))))

(defun p4-bvr--eval-expr (binary env-ov expr)
  (let ((r (p4-bvr--run binary env-ov (list "--batch" "-Q" "--eval" expr))))
    (unless (eql (plist-get r :rc) 0)
      (p4-bvr--die "%s failed (rc=%S) on %s\noutput:\n%s"
                   binary (plist-get r :rc) expr (plist-get r :stdout)))
    r))

(defun p4-bvr--measure-inner (binary env-ov expr trials)
  (let (times last-res last-gc last-jit)
    (dotimes (_ trials)
      (let ((r (p4-bvr--eval-expr binary env-ov expr)))
        (unless (plist-get r :bench-ms)
          (p4-bvr--die "missing BENCH_MS from %s\noutput:\n%s" binary (plist-get r :stdout)))
        (push (plist-get r :bench-ms) times)
        (setq last-res (plist-get r :result))
        (setq last-gc (plist-get r :gc))
        (setq last-jit (plist-get r :jit))))
    (list :ms (p4-bvr--median times)
          :result last-res
          :gc last-gc
          :jit last-jit)))

(defun p4-bvr--measure-eval-delta (elisp-bin binary env-ov base-n target-n trials)
  (let ((mk (lambda (n)
              (format "(progn (setq lexical-binding t) (let ((f (lambda (x) (+ x 1))) (i 0) (s 0)) (while (< i %d) (setq s (funcall f i) i (1+ i))) (princ (format \"BENCH_RESULT=%%S\\n\" s))))" n)))
        (cpu-deltas nil)
        (wall-deltas nil)
        (last-res nil))
    (dotimes (_ trials)
      (let* ((r1 (p4-bvr--run-supervised elisp-bin binary env-ov (list "--batch" "-Q" "--eval" (funcall mk base-n))))
             (r2 (p4-bvr--run-supervised elisp-bin binary env-ov (list "--batch" "-Q" "--eval" (funcall mk target-n)))))
        (unless (and (eql (plist-get r1 :rc) 0) (eql (plist-get r2 :rc) 0))
          (p4-bvr--die "%s delta eval failed (rc1=%S rc2=%S)" binary (plist-get r1 :rc) (plist-get r2 :rc)))
        (push (- (plist-get r2 :cpu-ms) (plist-get r1 :cpu-ms)) cpu-deltas)
        (push (- (plist-get r2 :wall-ms) (plist-get r1 :wall-ms)) wall-deltas)
        (setq last-res (plist-get r2 :result))))
    (let ((med-cpu (p4-bvr--median cpu-deltas))
          (med-wall (p4-bvr--median wall-deltas)))
      (when (<= med-cpu 0.0)
        (p4-bvr--die "%s measured non-positive median delta CPU %.3fms (deltas=%S)" binary med-cpu cpu-deltas))
      (list :ms med-cpu :wall-ms med-wall :result last-res))))

(defun p4-bvr--mk-eval-lex-0gc (n)
  (format "(progn (setq lexical-binding t gc-cons-threshold most-positive-fixnum) (let ((f (lambda (x) (+ x 1))) (i 0) (s 0) (t0 (float-time))) (while (< i %d) (setq s (funcall f i) i (1+ i))) (princ (format \"BENCH_MS=%%.3f\\nBENCH_RESULT=%%S\\n\" (* (- (float-time) t0) 1000.0) s))))" n))

(defun p4-bvr--mk-eval-defun-0gc (n)
  (format "(progn (setq lexical-binding t gc-cons-threshold most-positive-fixnum) (defun bvr--d (x) (+ x 1)) (let ((i 0) (s 0) (t0 (float-time))) (while (< i %d) (setq s (bvr--d i) i (1+ i))) (princ (format \"BENCH_MS=%%.3f\\nBENCH_RESULT=%%S\\n\" (* (- (float-time) t0) 1000.0) s))))" n))

(defun p4-bvr--mk-eval-dyn (n zero-gc)
  (format "(progn (setq lexical-binding nil%s) (let ((f (lambda (x) (+ x 1))) (i 0) (s 0) (t0 (float-time))) (while (< i %d) (setq s (funcall f i) i (1+ i))) (princ (format \"BENCH_MS=%%.3f\\nBENCH_RESULT=%%S\\n\" (* (- (float-time) t0) 1000.0) s))))"
          (if zero-gc " gc-cons-threshold most-positive-fixnum" "")
          n))

(defun p4-bvr--mk-eval-int (n)
  (format "(progn (setq lexical-binding t gc-cons-threshold most-positive-fixnum) (let ((i 0) (s 0) (t0 (float-time))) (while (< i %d) (setq s (+ s (logand i 255)) i (1+ i))) (princ (format \"BENCH_MS=%%.3f\\nBENCH_RESULT=%%S\\n\" (* (- (float-time) t0) 1000.0) s))))" n))

(defun p4-bvr--mk-bc-b1 (n)
  (format "(progn (require 'bytecomp) (let ((f (byte-compile (lambda (x) (+ x 3)))) (drv (byte-compile (lambda (fn k) (let ((i 0) (s 0)) (while (< i k) (setq s (funcall fn i) i (1+ i))) s))))) (funcall drv f 100) (let ((t0 (float-time)) (r (funcall drv f %d))) (princ (format \"BENCH_MS=%%.3f\\nBENCH_RESULT=%%S\\n\" (* (- (float-time) t0) 1000.0) r)) (when (fboundp 'femacs-jit-status) (princ (format \"JIT_STAT=%%S\\n\" (femacs-jit-status)))))))" n))

(defun p4-bvr--mk-bc-b2 (n)
  (format "(progn (require 'bytecomp) (defun bvr--b2-fn (x) (+ x 3)) (byte-compile 'bvr--b2-fn) (let ((drv (byte-compile (lambda (k) (let ((i 0) (s 0)) (while (< i k) (setq s (bvr--b2-fn i) i (1+ i))) s))))) (funcall drv 100) (let ((t0 (float-time)) (r (funcall drv %d))) (princ (format \"BENCH_MS=%%.3f\\nBENCH_RESULT=%%S\\n\" (* (- (float-time) t0) 1000.0) r)) (when (fboundp 'femacs-jit-status) (princ (format \"JIT_STAT=%%S\\n\" (femacs-jit-status)))))))" n))

(defun p4-bvr--mk-bc-b2-eager (n)
  "Measure N direct calls after preparing both native entries."
  (prin1-to-string
   `(let ((native (femacs-jit-set-enabled nil)))
      (require 'bytecomp)
      (defun bvr--b2-fn (x) (+ x 3))
      (byte-compile 'bvr--b2-fn)
      (let ((drv (byte-compile
                  (lambda (k)
                    (let ((i 0) (s 0))
                      (while (< i k)
                        (setq s (bvr--b2-fn i) i (1+ i)))
                      s)))))
        (when native
          (femacs-jit-compile (symbol-function 'bvr--b2-fn))
          (femacs-jit-compile drv)
          (femacs-jit-set-enabled t))
        (funcall drv 250000)
        (let* ((before (femacs-jit-status))
               (t0 (float-time))
               (result (funcall drv ,n))
               (ms (* 1000.0 (- (float-time) t0)))
               (after (femacs-jit-status)))
          (when (and native
                     (or (/= (plist-get before :compiles) (plist-get after :compiles))
                         (/= (plist-get before :osr-hits) (plist-get after :osr-hits))
                         (<= (plist-get after :hits) (plist-get before :hits))))
            (error "Expected steady-state execution of the prepared native driver"))
          (princ (format "BENCH_MS=%.3f\nBENCH_RESULT=%S\nJIT_STAT=%S\n"
                         ms result after)))))))

(defun p4-bvr--mk-bc-b4 (n)
  (format "(progn (require 'bytecomp) (let ((f (byte-compile (eval '(lambda (bvr--dyn-x) (+ bvr--dyn-x 3)) nil))) (drv (byte-compile (lambda (fn k) (let ((i 0) (s 0)) (while (< i k) (setq s (funcall fn i) i (1+ i))) s))))) (funcall drv f 100) (let ((t0 (float-time)) (r (funcall drv f %d))) (princ (format \"BENCH_MS=%%.3f\\nBENCH_RESULT=%%S\\n\" (* (- (float-time) t0) 1000.0) r)) (when (fboundp 'femacs-jit-status) (princ (format \"JIT_STAT=%%S\\n\" (femacs-jit-status)))))))" n))

(defun p4-bvr--mk-bc-b5 (n)
  (format "(progn (require 'bytecomp) (let ((drv (byte-compile (lambda (k) (let ((i 0) (s 0)) (while (< i k) (setq s (+ s i) i (1+ i))) s))))) (funcall drv 2000) (let ((t0 (float-time)) (r (funcall drv %d))) (princ (format \"BENCH_MS=%%.3f\\nBENCH_RESULT=%%S\\n\" (* (- (float-time) t0) 1000.0) r)))))" n))

(defun p4-bvr--workload-utf16 (text)
  "Construct UTF-16LE from TEXT a code unit at a time."
  (with-temp-buffer
    (set-buffer-multibyte nil)
    (mapc (lambda (code)
            (if (< code #x10000)
                (insert (unibyte-string (logand code #xff) (ash code -8)))
              (let ((scalar (- code #x10000)))
                (insert (unibyte-string (logand (ash scalar -10) #xff)
                                        (+ #xd8 (ash scalar -18))
                                        (logand scalar #xff)
                                        (+ #xdc (logand (ash scalar -8) 3)))))))
          (string-to-list text))
    (buffer-string)))

(defun p4-bvr--prepare-workload (workload)
  "Prepare deterministic input for WORKLOAD and return the timed operation."
  (pcase workload
    ((or 'utf16-small-strings 'utf16-bulk)
     (let ((text (mapconcat #'identity
                            (make-list 12000 "value = (42 + λ + 中 + 😀);\n") ""))
           (encode (if (eq workload 'utf16-small-strings)
                       #'p4-bvr--workload-utf16
                     (lambda (s) (encode-coding-string s 'utf-16le-unix)))))
       (lambda ()
         (let ((bytes (funcall encode text)))
           (list (length bytes) (secure-hash 'sha256 bytes))))))
    ('compile
     (require 'bytecomp)
     (lambda ()
       (let ((total 0))
         (dotimes (i 600 total)
           (let ((fun (byte-compile
                       `(lambda (x)
                          (let ((n (+ x ,i)))
                            (when (>= n 0) (logand n 255)))))))
             (setq total (+ total (funcall fun i))))))))
    ('bytecode-assembly
     (require 'bytecomp)
     (lambda ()
       (with-temp-buffer
         (set-buffer-multibyte nil)
         (dotimes (i 10000)
           ;; LAP entries are mutable and may not be reused after assembly.
           (let* ((tag (list 'TAG nil))
                  (constant (logand i 127))
                  (lap (list (cons 'byte-constant constant)
                             (cons 'byte-goto-if-nil tag)
                             (cons 'byte-constant 1)
                             (list 'byte-return)
                             tag
                             (cons 'byte-constant 2)
                             (list 'byte-return))))
             (insert (byte-compile-lapcode lap))))
         (list (buffer-size) (secure-hash 'sha256 (current-buffer))))))
    ('buffer-edits
     (let ((text (mapconcat #'identity
                            (make-list 20000 "INFO request=abc status=200\n") "")))
       (lambda ()
         (with-temp-buffer
           (insert text)
           (goto-char (point-min))
           (let ((count 0))
             (while (re-search-forward "request=[a-z]+" nil t)
               (replace-match "request=masked-id" t t)
               (setq count (1+ count)))
             (list count (secure-hash 'sha256 (current-buffer))))))))
    ('buffer-local-edits
     (let ((text (mapconcat #'identity
                            (make-list 20000 "title = λ; label = draft\n") "")))
       (lambda ()
         (with-temp-buffer
           (insert text)
           (buffer-enable-undo)
           (goto-char (point-min))
           (dotimes (_ 4000)
             (forward-line 3)
             (forward-char 8)
             (insert "中")
             (delete-char 1)
             (undo-boundary))
           (list (buffer-size) (point) (secure-hash 'sha256 (current-buffer)))))))
    ('utf8-edit-save
     (let* ((dir (make-temp-file "femacs-utf8-edit-" t))
            (input (expand-file-name "input.txt" dir))
            (output (expand-file-name "output.txt" dir))
            (payload (mapconcat #'identity
                                (make-list 12000 "value = 42 λ中😀;\n") ""))
            (expected (secure-hash 'sha256
                                   (encode-coding-string
                                    (concat payload "target = new λ中😀;\n" payload)
                                    'utf-8-unix)))
            (coding-system-for-write 'utf-8-unix))
       (with-temp-file input
         (insert payload "target = old λ中😀;\n" payload))
       (lambda ()
         (unwind-protect
             (let ((coding-system-for-read 'utf-8-unix)
                   (coding-system-for-write 'utf-8-unix))
               (with-temp-buffer
                 (insert-file-contents input)
                 (unless (search-forward "target = old" nil t)
                   (error "UTF-8 input is missing its edit target"))
                 (replace-match "target = new" t t)
                 (write-region nil nil output nil 'silent))
               (with-temp-buffer
                 (set-buffer-multibyte nil)
                 (insert-file-contents-literally output)
                 (let ((digest (secure-hash 'sha256 (current-buffer))))
                   (unless (equal digest expected)
                     (error "UTF-8 edit did not produce the expected bytes"))
                   digest)))
           (delete-directory dir t)))))
    ('json
     (let ((text (concat "[" (mapconcat #'identity
                                        (make-list 16000 "[42,\"widget\",true,null]") ",")
                         "]")))
       (lambda ()
         (let* ((records (json-parse-string text))
                (encoded (json-serialize records)))
           (list (length records) (secure-hash 'sha256 encoded))))))
    ('json-objects
     (let* ((record "{\"id\":42,\"name\":\"λ中\",\"meta\":{\"active\":true},\"tags\":[\"x\",\"y\"]}")
            (text (concat "[" (mapconcat #'identity (make-list 5000 record) ",") "]")))
       (lambda ()
         (let* ((records (json-parse-string text))
                (encoded (json-serialize records))
                (decoded (json-parse-string encoded))
                (count (length decoded)))
           (unless (and (= count 5000)
                        (cl-every
                         (lambda (entry)
                           (and (= (hash-table-count entry) 4)
                                (eql (gethash "id" entry) 42)
                                (equal (gethash "name" entry) "λ中")
                                (eq (gethash "active" (gethash "meta" entry)) t)
                                (equal (gethash "tags" entry) ["x" "y"])))
                         decoded))
             (error "JSON object round trip changed the data"))
           count))))
    ((or 'regex-anchored 'regex-sparse-lines)
     (let* ((record "INFO message=ready id=01234567 status=200\n")
            (line (if (eq workload 'regex-anchored)
                      record
                    (concat "DEBUG " (make-string 510 ?x) " λ\n" record)))
            (text (mapconcat #'identity (make-list 12000 line) "")))
       (lambda ()
         (with-temp-buffer
           (insert text)
           (goto-char (point-min))
           (let ((count 0)
                 (id-sum 0))
             (while (re-search-forward "^INFO .*id=\\([0-9]+\\) status=200$" nil t)
               (setq count (1+ count)
                     id-sum (+ id-sum (string-to-number (match-string 1)))))
             (list count id-sum))))))
    ('unicode-case-fold-search
     (let ((buffer (generate-new-buffer " *VM Unicode search*")))
       (with-current-buffer buffer
         (dotimes (_ 12000)
           (insert "Λopen-Λ中 42\nλopen-λ文 42\n😀open-Λ中 42\n")))
       (lambda ()
         (unwind-protect
             (with-current-buffer buffer
               (goto-char (point-min))
               (let ((case-fold-search t)
                     (count 0)
                     (id-sum 0))
                 (while (re-search-forward
                         "^\\([[:alnum:]]\\)open-λ[中文] \\([[:digit:]]+\\)$" nil t)
                   (unless (eq (downcase (char-after (match-beginning 1))) ?λ)
                     (error "Unicode search matched a non-letter record"))
                   (setq count (1+ count)
                         id-sum (+ id-sum (string-to-number (match-string-no-properties 2)))))
                 (unless (and (= count 24000) (= id-sum 1008000))
                   (error "Wrong Unicode search result: %S" (list count id-sum)))
                 (list count id-sum)))
           (kill-buffer buffer)))))
    ('hot-bitwise
     (require 'bytecomp)
     (defalias 'p4-bvr--bitwise-step
       (byte-compile (lambda (acc i)
                       (logand #x3fffffff (logxor (+ acc 13579) (* i 17))))))
     (let ((run (byte-compile
                 (lambda (n)
                   (let ((i 0) (acc 7))
                     (while (< i n)
                       (setq acc (p4-bvr--bitwise-step acc i) i (1+ i)))
                     acc)))))
       (dotimes (_ 20) (funcall run 15000))
       (lambda () (funcall run 12000000))))
    ('mixed-allocation
     (lambda ()
       (let ((working-set (make-hash-table :size 4096))
             (total 0))
         (dotimes (i 400000)
           (let* ((key (logand i 4095))
                  (previous (gethash key working-set)))
             (when previous
               (setq total (+ total (car (aref previous 0)))))
             (puthash key (vector (list i (1+ i)) key) working-set)))
         (list (hash-table-count working-set) total))))
    (_ (error "Unknown VM workload %S" workload))))

(defun p4-bvr--run-workload (workload)
  (let* ((operation (p4-bvr--prepare-workload workload))
         (start (float-time))
         (result (funcall operation))
         (ms (* 1000.0 (- (float-time) start))))
    (princ (format "BENCH_MS=%.3f\nBENCH_RESULT=%S\n" ms result))))

(defun p4-bvr--mk-switch-loop ()
  "Measure a hot five-way bytecode switch under default JIT admission."
  (prin1-to-string
   '(progn
      (require 'bytecomp)
      (require 'cl-lib)
      (let* ((fn (byte-compile
                  (lambda (n)
                    (let ((sum 0) (i 0) (kind 'open))
                      (while (< i n)
                        (cond ((eq kind 'open) (setq sum (+ sum 1) kind 'key))
                              ((eq kind 'key) (setq sum (+ sum 2) kind 'value))
                              ((eq kind 'value) (setq sum (+ sum 3) kind 'close))
                              ((eq kind 'close) (setq sum (+ sum 4) kind 'separator))
                              ((eq kind 'separator) (setq sum (+ sum 5) kind 'open)))
                        (setq i (1+ i)))
                      sum))))
             (table (cl-find-if #'hash-table-p (aref fn 2))))
        (unless (and table (= (hash-table-count table) 5)
                     (= (funcall fn 5000) 15000))
          (error "Expected a five-way bytecode switch"))
        (let* ((before (femacs-jit-status))
               (t0 (float-time))
               (result (funcall fn 5000000))
               (ms (* 1000.0 (- (float-time) t0)))
               (after (femacs-jit-status)))
          (when (and (plist-get before :enabled)
                     (<= (plist-get after :osr-hits) (plist-get before :osr-hits)))
            (error "Expected OSR in the switch loop"))
          (princ (format "BENCH_MS=%.3f\nBENCH_RESULT=%S\nJIT_STAT=%S\n"
                         ms result after)))))))

(defun p4-bvr--run-jit-workload (workload)
  (require 'bytecomp)
  (let* ((operation
          (pcase workload
            ('many-closures
             (lambda ()
               (let ((total 0) (arg '(a b c)))
                 (dotimes (i 1024 total)
                   (let ((fn (byte-compile `(lambda (x) (+ ,i (length x))))))
                     (dotimes (_ 32)
                       (setq total (+ total (funcall fn arg)))))))))
            ('fused-sum
             (let ((fn (byte-compile (lambda (n)
                                       (let ((acc 0))
                                         (dotimes (i n) (setq acc (+ acc i)))
                                         acc)))))
               (when (plist-get (femacs-jit-status) :enabled)
                 (femacs-jit-compile fn))
               (garbage-collect)
               (lambda ()
                 (let (sum)
                   (dotimes (_ 32 sum) (setq sum (funcall fn 5000000)))))))
            ('sustained-compile
             (require 'cl-lib)
             (let* ((env-alist '((add . 1) (sub . 2) (mul . 3) (shr . 4)
                                 (var . 5) (let . 6) (if . 7) (call . 8)))
                    (names '("alpha" "beta" "gamma" "delta"))
                    (tags '(add sub mul shr var let))
                    (nodes (vector 'add 'sub 'mul 'shr))
                    (opt-fn (byte-compile
                             (lambda (a b &optional c &rest more)
                               (+ a b (or c 3) (length more)))))
                    (eval-ir
                     (byte-compile
                      (lambda (rounds env-al key-names tag-list node-vec leaf-fn)
                        (let ((acc 0)
                              (i 0))
                          (while (< i rounds)
                            (let* ((idx (% i 4))
                                   (op (elt node-vec idx))
                                   (pair (assq op env-al))
                                   (code (if pair (cdr pair) 0))
                                   (tail (nthcdr idx tag-list))
                                   (nm (elt key-names idx))
                                   (k 0))
                              (when (symbolp op)
                                (setq acc (+ acc code)))
                              (when (memq op tag-list)
                                (setq acc (+ acc (length tail))))
                              (when (member nm '("alpha" "gamma"))
                                (setq acc (+ acc 17)))
                              (when (string= nm "beta")
                                (setq acc (+ acc 11)))
                              (setq acc (+ acc (cond ((eq op 'add) 5)
                                                     ((eq op 'sub) 9)
                                                     ((eq op 'mul) 13)
                                                     (t 19))))
                              (when (= (% i 64) 0)
                                (setq acc (+ acc (funcall leaf-fn code (% i 8) 5 1 2))))
                              (while (< k 56)
                                (setq acc (% (+ acc (* (+ k 1) (+ code 3))) 1073741823))
                                (setq k (1+ k))))
                            (setq i (1+ i)))
                          acc)))))
               (lambda ()
                 (let ((total 0))
                   (dotimes (r 240)
                     (let* ((form `(lambda (u)
                                     (pcase u
                                       (0 1)
                                       (_ (cl-loop for j from 0 below 4
                                                   sum (+ u j ,(% r 16)))))))
                            (expanded (macroexpand-all form))
                            (compiled (byte-compile expanded)))
                       (setq total (% (+ total (funcall compiled r)) 1073741823))))
                   (dotimes (_ 14)
                     (setq total (% (+ total (funcall eval-ir 18000 env-alist names tags nodes opt-fn)) 1073741823)))
                   total))))))
         (start (float-time))
         (result (funcall operation)))
    (princ (format "BENCH_MS=%.6f\nBENCH_RESULT=%S\nJIT_STAT=%S\n"
                   (* 1000.0 (- (float-time) start)) result
                   (if (fboundp 'femacs-jit-status) (femacs-jit-status) nil)))))

(defun p4-bvr--jit-report (script elisp cache-dir)
  (let ((env (list (concat "LISP_CACHE_DIR=" cache-dir) "LISP_NO_AUTO_WARM=1" "LC_ALL=C"))
        lines)
    (dolist (spec '((many-closures 16859136 :cpu-ms 1.35)
                    (lexical-funcall 5000002 :bench-ms 0.90)
                    (lexical-defun 5000002 :bench-ms 0.90)
                    (lexical-defun-eager 20000002 :bench-ms 0.90)
                    (fused-sum 12499997500000 :bench-ms 2.0)
                    (switch-loop 15000000 :bench-ms 0.90)
                    (sustained-compile 72224293 :bench-ms 0.90)))
      (pcase-let* ((`(,workload ,expected ,metric ,limit) spec)
                   (expr (pcase workload
                           ('lexical-funcall (p4-bvr--mk-bc-b1 5000000))
                           ('lexical-defun (p4-bvr--mk-bc-b2 5000000))
                           ('lexical-defun-eager (p4-bvr--mk-bc-b2-eager 20000000))
                           ('switch-loop (p4-bvr--mk-switch-loop))
                           (_ (p4-bvr--workload-expression script `(p4-bvr--run-jit-workload ',workload)))))
                   (args (list "--batch" "-Q" "--eval" expr))
                   (workload-env (if (eq workload 'lexical-defun-eager)
                                     (cons "FEMACS_JIT_THRESHOLD=100000000" env)
                                   env))
                   (samples (make-hash-table :test #'eq))
                   (compile-us nil))
        (dotimes (trial 3)
          (dolist (mode (if (= trial 1) '(off auto) '(auto off)))
            (let* ((enabled (eq mode 'auto))
                   (mode-env (if enabled workload-env (cons "FEMACS_JIT=0" workload-env)))
                   (run (p4-bvr--run-supervised elisp elisp mode-env args))
                   (elapsed (plist-get run metric))
                   (jit (plist-get run :jit)))
              (unless (and (eql (plist-get run :rc) 0) (equal (plist-get run :result) expected)
                           (numberp elapsed) (> elapsed 0)
                           (eq (plist-get jit :enabled) (and enabled t)))
                (p4-bvr--die "invalid JIT workload %S in %S mode: %S" workload mode run))
              (when enabled
                (unless (> (plist-get jit :compiles) 0)
                  (p4-bvr--die "JIT workload %S did not exercise native compilation" workload))
                (push (plist-get jit :compile-us) compile-us))
              (push elapsed (gethash mode samples)))))
        (let* ((auto (p4-bvr--median (gethash 'auto samples)))
               (off (p4-bvr--median (gethash 'off samples)))
               (ratio (/ auto off)))
          (when (> ratio limit)
            (p4-bvr--die "JIT workload %s: automatic %.3fms vs off %.3fms, %.2fx exceeds %.2fx"
                         workload auto off ratio limit))
          (push (format "  %-15s %s, auto=%.3f ms, off=%.3f ms, %.2fx, compile=%.3f ms"
                        workload (if (eq metric :cpu-ms) "child CPU" "steady-state wall")
                        auto off ratio (/ (p4-bvr--median compile-us) 1000.0))
                lines))))
    (append (nreverse lines) '("BENCH_JIT_WORKLOADS_PASS"))))

(defun p4-bvr--fresh-string-ms ()
  (p4-bvr--median
   (cl-loop repeat 3 collect
            (let ((gc-cons-threshold most-positive-fixnum)
                  (start (float-time))
                  last)
              (dotimes (_ 150000)
                (setq last (unibyte-string 65 255)))
              (prog1 (* 1000.0 (- (float-time) start))
                (unless (and (= (length last) 2) (= (aref last 0) 65)
                             (= (aref last 1) 255) (not (multibyte-string-p last)))
                  (error "Wrong unibyte-string bytes")))))))

(defun p4-bvr--run-string-cache-check ()
  (require 'bytecomp)
  (let* ((template (byte-compile (lambda (x) (+ x 3))))
         (code (aref template 1))
         (constants (aref template 2))
         (extra 4096)
         live)
    (femacs-jit-compile template)
    (garbage-collect)
    (let ((baseline (plist-get (femacs-jit-status) :cached))
          (small-ms (p4-bvr--fresh-string-ms))
          (small-write-ms (p4-bvr--string-write-ms)))
      (dotimes (_ extra)
        (let ((fun (make-byte-code (aref template 0) (copy-sequence code)
                                   constants (aref template 3))))
          (push fun live)
          (femacs-jit-compile fun)))
      (garbage-collect)
      (let ((cached (plist-get (femacs-jit-status) :cached))
            (large-ms (p4-bvr--fresh-string-ms))
            (large-write-ms (p4-bvr--string-write-ms)))
        (unless (and (> baseline 0) (>= cached extra)
                     (= (length live) extra) (= (funcall template 0) 3))
          (error "Bytecode cache was not populated: %S -> %S" baseline cached))
        (princ (format "BENCH_RESULT=(%d %d %.3f %.3f %.3f %.3f)\n"
                       baseline cached small-ms large-ms small-write-ms large-write-ms))))))

(defun p4-bvr--string-write-ms ()
  (p4-bvr--median
   (cl-loop repeat 3 collect
            (let* ((text (make-string 2 65))
                   (start (float-time)))
              (dotimes (i 150000)
                (aset text 1 (+ 65 (logand i 1))))
              (prog1 (* 1000.0 (- (float-time) start))
                (unless (equal text "AB")
                  (error "Wrong ordinary string bytes")))))))

(defun p4-bvr--workload-expression (script form)
  (prin1-to-string `(progn (load ,script nil t) ,form)))

(defun p4-bvr--check-string-cache (script binary env label)
  (let* ((probe (p4-bvr--workload-expression script '(p4-bvr--run-string-cache-check)))
         (result (plist-get (p4-bvr--eval-expr binary env probe) :result)))
    (unless (and (listp result) (= (length result) 6) (cl-every #'numberp result))
      (p4-bvr--die "%s did not return string cache timings: %S" label result))
    (pcase-let ((`(,small ,large ,small-ms ,large-ms ,small-write-ms ,large-write-ms) result))
      (let ((ratio (/ large-ms (max small-ms 0.01)))
            (write-ratio (/ large-write-ms (max small-write-ms 0.01))))
        ;; A generous relative allowance isolates cache-dependent scaling from
        ;; ordinary timing noise and avoids architecture-specific absolutes.
        (when (> ratio 5.0)
          (p4-bvr--die "%s fresh string construction %.2fx slower with %d cached units (limit 5.0x)"
                       label ratio large))
        (when (> write-ratio 5.0)
          (p4-bvr--die "%s ordinary string writes %.2fx slower with %d cached units (limit 5.0x)"
                       label write-ratio large))
        (format "  String cache (%s): %d -> %d units, constructors %.2f -> %.2f ms (%.2fx), writes %.2f -> %.2f ms (%.2fx), PASS"
                label small large small-ms large-ms ratio small-write-ms large-write-ms write-ratio)))))

(defun p4-bvr--workload-report (script binaries)
  (let (lines utf16-result)
    (push (format "Workloads (%s, three trials per engine, median inner wall time)"
                  system-configuration)
          lines)
    (dolist (workload '(utf16-small-strings utf16-bulk compile bytecode-assembly
                        buffer-edits buffer-local-edits utf8-edit-save json json-objects
                        regex-anchored regex-sparse-lines unicode-case-fold-search
                        hot-bitwise mixed-allocation))
      (message "[%s] Benchmarking %s" (format-time-string "%FT%T%z") workload)
      (let ((expr (p4-bvr--workload-expression script `(p4-bvr--run-workload ',workload)))
            (samples (make-hash-table :test #'equal))
            result)
        (dotimes (trial 3)
          (dolist (engine (if (= trial 1) (reverse binaries) binaries))
            (pcase-let* ((`(,label ,binary ,env) engine)
                         (run (p4-bvr--eval-expr binary env expr))
                         (value (plist-get run :result))
                         (ms (plist-get run :bench-ms)))
              (unless (and value (numberp ms) (> ms 0)
                           (or (null result) (equal result value)))
                (p4-bvr--die "%s %s invalid result: expected %S, got %S"
                             label workload result run))
              (setq result value)
              (push ms (gethash label samples)))))
        (pcase workload
          ('utf16-small-strings (setq utf16-result result))
          ('utf16-bulk
           (unless (equal utf16-result result)
             (p4-bvr--die "UTF-16LE implementations disagree: %S vs %S" utf16-result result))))
        (let ((ref-ms (max 0.01 (p4-bvr--median (gethash "ref" samples)))))
          (push (format "  %-20s %s  result=%S" workload
                        (mapconcat
                         (lambda (engine)
                           (let* ((label (car engine))
                                  (ms (p4-bvr--median (gethash label samples))))
                             (format "%s=%.2f ms (%.2fx)" label ms (/ ms ref-ms))))
                         binaries " | ")
                        result)
                lines))))
    (dolist (engine (cdr binaries))
      (pcase-let ((`(,label ,binary ,env) engine))
        (message "[%s] Checking fresh strings against %s JIT cache size"
                 (format-time-string "%FT%T%z") label)
        (push (p4-bvr--check-string-cache script binary env label) lines)))
    (push "BENCH_VM_WORKLOADS_PASS" lines)
    (nreverse lines)))

(defun p4-bvr--check-gc (binary env-ov lines)
  (let* ((expr "(progn (setq lexical-binding t) (defun bvr--gc-loop (n) (let ((f (lambda (x) (+ x 1))) (i 0) (s 0)) (while (< i n) (setq s (funcall f i) i (1+ i))) s)) (femacs-gc-reset-stats) (let ((r (bvr--gc-loop 120000))) (princ (format \"BENCH_RESULT=%S\\nGC_STAT=%S\\n\" r (femacs-gc-stats)))))")
         (r (p4-bvr--eval-expr binary env-ov expr))
         (gc (plist-get r :gc))
         (recl (float (or (plist-get gc :minor-reclaimed) 0)))
         (prom (float (or (plist-get gc :minor-promoted) 0)))
         (maj (or (plist-get gc :major-completed) -1))
         (min-c (or (plist-get gc :minor-count) 0))
         (tot (+ recl prom))
         (pct (if (> tot 0.0) (* 100.0 (/ recl tot)) 0.0)))
    (unless (and (eql (plist-get r :result) 120000)
                 (= maj 0)
                 (> min-c 0)
                 (>= pct 98.0))
      (p4-bvr--die "%s default-GC telemetry failed: gc=%S reclaim=%.2f%%" binary gc pct))
    (push (format "  GC (%s): minor=%d major=%d reclaim=%.2f%%"
                  (file-name-nondirectory binary) min-c maj pct)
          lines)
    lines))

(defun p4-bvr--check-elisp-4core (elisp elisp-env lines)
  (let* ((expr "(progn (setq lexical-binding t) (require 'bytecomp) (require 'std/task) (defun bvr--par-work (n) (let ((f (lambda (x) (+ x 3))) (g (lambda (x) (+ x 5))) (i 0) (s 0)) (while (< i n) (setq s (+ s (car (cons (funcall f i) (funcall g i))))) (setq i (1+ i))) s)) (byte-compile 'bvr--par-work) (let* ((items (make-list 16 5000000)) (w0 (float-time)) (r1 (std-task-parallel-map #'bvr--par-work items 1)) (ms1 (* (- (float-time) w0) 1000.0)) (w1 (float-time)) (r4 (std-task-parallel-map #'bvr--par-work items 4)) (ms4 (* (- (float-time) w1) 1000.0))) (unless (equal r1 r4) (error \"4core result mismatch\")) (princ (format \"BENCH_RESULT=%S\\nPAR_STAT=(%.2f %.2f %.2f %S)\\n\" (car r4) ms1 ms4 (/ ms1 (max ms4 0.01)) (car r4)))))")
         (r (p4-bvr--eval-expr elisp elisp-env expr))
         (txt (plist-get r :stdout)))
    (unless (string-match "PAR_STAT=(\\([0-9.]+\\) \\([0-9.]+\\) \\([0-9.]+\\) \\([0-9]+\\))" txt)
      (p4-bvr--die "missing PAR_STAT from elisp 4-core scaling\noutput:\n%s" txt))
    (let ((ms1 (string-to-number (match-string 1 txt)))
          (ms4 (string-to-number (match-string 2 txt)))
          (sp (string-to-number (match-string 3 txt)))
          (val (string-to-number (match-string 4 txt))))
      (unless (>= sp 3.0)
        (p4-bvr--die "elisp 4-core No-GIL scaling %.2fx < 3.00x (w1=%.2fms w4=%.2fms)"
                     sp ms1 ms4))
      (push (format "  No-GIL 4-core std-task-parallel-map (elisp): w1=%.2fms w4=%.2fms speedup=%.2fx val=%d"
                    ms1 ms4 sp val)
            lines)
      lines)))

(defun p4-bvr--emit-report (lines out-path)
  (let ((report (concat (mapconcat #'identity lines "\n") "\n")))
    (princ report)
    (when out-path
      (make-directory (file-name-directory out-path) t)
      (with-temp-file out-path
        (insert report)))))

(cl-defun p4-bvr--main (argv)
  (let* ((script-file (expand-file-name load-file-name))
         (repo (directory-file-name (file-name-directory (directory-file-name (file-name-directory script-file)))))
         (femacs (expand-file-name "build/terminal/port/src/emacs" repo))
         (elisp (expand-file-name "target/release/elisp" repo))
         (ref (or (getenv "FEMACS_REF_EMACS")
                  (cl-find-if #'file-executable-p '("/opt/homebrew/bin/emacs" "/usr/local/bin/emacs"))
                  (executable-find "emacs")
                  "/opt/homebrew/bin/emacs"))
         (cache-dir (expand-file-name "build/phase4-bench/elisp-cache" repo))
         (out-path nil)
         (workloads-only nil)
         (jit-only nil)
         (args argv))
    (while args
      (let ((tok (pop args)))
        (cond
         ((equal tok "--femacs") (setq femacs (expand-file-name (pop args))))
         ((equal tok "--elisp") (setq elisp (expand-file-name (pop args))))
         ((equal tok "--ref") (setq ref (expand-file-name (pop args))))
         ((equal tok "--cache-dir") (setq cache-dir (expand-file-name (pop args))))
         ((equal tok "--out") (setq out-path (expand-file-name (pop args))))
         ((equal tok "--workloads-only") (setq workloads-only t))
         ((equal tok "--jit-only") (setq jit-only t))
         (t (p4-bvr--die "Unknown option: %s" tok)))))
    (dolist (bin (if jit-only (list elisp) (list femacs elisp ref)))
      (unless (file-executable-p bin)
        (p4-bvr--die "Executable not found: %s" bin)))

    ;; Warm isolated `.pdmp` cache for `elisp` before timing.
    (make-directory cache-dir t)
    (let ((warm-res (p4-bvr--run elisp '("LC_ALL=C") (list "--cache-dir" cache-dir "cache" "warm" "--quiet"))))
      (unless (eql (plist-get warm-res :rc) 0)
        (p4-bvr--die "elisp cache warm failed (rc=%S)\n%s" (plist-get warm-res :rc) (plist-get warm-res :stdout))))

    (when jit-only
      (cl-return-from p4-bvr--main
        (p4-bvr--emit-report (p4-bvr--jit-report script-file elisp cache-dir) out-path)))

    (let* ((fe-jit1 '("FEMACS_JIT=1" "LC_ALL=C"))
           (fe-jit0 '("FEMACS_JIT=0" "LC_ALL=C"))
           (el-jit1 (list (concat "LISP_CACHE_DIR=" cache-dir) "LISP_NO_AUTO_WARM=1" "FEMACS_JIT=1" "LC_ALL=C"))
           (el-jit0 (list (concat "LISP_CACHE_DIR=" cache-dir) "LISP_NO_AUTO_WARM=1" "FEMACS_JIT=0" "LC_ALL=C"))
           (ref-env '("LC_ALL=C"))
           (workload-lines
            (p4-bvr--workload-report
             script-file (list (list "ref" ref ref-env)
                               (list "femacs" femacs fe-jit1)
                               (list "elisp" elisp el-jit1))))
           (lines nil)
           (delta-lines nil)
           (jit-lines nil)
           (enforce-abs (string-match-p "aarch64\\|arm64" system-configuration))
           (rows
            (list
             (list "Eval default-GC d60->120k (CPU)" 'delta (list 60000 120000) fe-jit1 el-jit1 7.5 0.50)
             (list "Eval default-GC d60->360k (CPU)" 'delta (list 60000 360000) fe-jit1 el-jit1 32.0 0.50)
             (list "Eval lexical 0-GC (600k)" 'inner (p4-bvr--mk-eval-lex-0gc 600000) fe-jit1 el-jit1 46.0 0.80)
             (list "Eval defun 0-GC (600k)" 'inner (p4-bvr--mk-eval-defun-0gc 600000) fe-jit1 el-jit1 40.0 0.78)
             (list "Eval dynamic default (600k)" 'inner (p4-bvr--mk-eval-dyn 600000 nil) fe-jit1 el-jit1 nil 0.76)
             (list "Eval dynamic 0-GC (600k)" 'inner (p4-bvr--mk-eval-dyn 600000 t) fe-jit1 el-jit1 nil 0.76)
             (list "Eval pure-int (600k)" 'inner (p4-bvr--mk-eval-int 600000) fe-jit1 el-jit1 nil 0.76)
             (list "Bytecode B1 funcall JIT=1 (5M)" 'inner (p4-bvr--mk-bc-b1 5000000) fe-jit1 el-jit1 20.0 0.40)
             (list "Bytecode B1 funcall JIT=0 (5M)" 'inner (p4-bvr--mk-bc-b1 5000000) fe-jit0 el-jit0 50.0 1.00)
             (list "Bytecode B2 defun JIT=1 (5M)" 'inner (p4-bvr--mk-bc-b2 5000000) fe-jit1 el-jit1 18.0 0.40)
             (list "Bytecode B2 defun JIT=0 (5M)" 'inner (p4-bvr--mk-bc-b2 5000000) fe-jit0 el-jit0 49.0 1.00)
             (list "Bytecode B4 dynamic JIT=1 (5M)" 'inner (p4-bvr--mk-bc-b4 5000000) fe-jit1 el-jit1 85.0 0.84)
             (list "Bytecode B5 pure-int JIT=1 (20M)" 'inner (p4-bvr--mk-bc-b5 20000000) fe-jit1 el-jit1 7.5 0.08)
             (list "Bytecode B5 pure-int JIT=0 (20M)" 'inner (p4-bvr--mk-bc-b5 20000000) fe-jit0 el-jit0 7.5 0.08))))
      (when workloads-only
        (cl-return-from p4-bvr--main (p4-bvr--emit-report workload-lines out-path)))
      (push "====================================================================================================" lines)
      (push (format "%-34s | %9s | %9s (%5s) | %9s (%5s) | %s"
                    "Benchmark" "Ref(ms)" "femacs" "F/R" "elisp" "E/R" "Status")
            lines)
      (push "-----------------------------------+-----------+-----------------+-----------------+-------" lines)
      (dolist (row rows)
        (let* ((label (nth 0 row))
               (kind (nth 1 row))
               (payload (nth 2 row))
               (fe-env (nth 3 row))
               (el-env (nth 4 row))
               (max-abs (nth 5 row))
               (max-ratio (nth 6 row))
               (m-ref (if (eq kind 'delta)
                          (p4-bvr--measure-eval-delta elisp ref ref-env (car payload) (cadr payload) 7)
                        (p4-bvr--measure-inner ref ref-env payload 5)))
               (m-fe (if (eq kind 'delta)
                         (p4-bvr--measure-eval-delta elisp femacs fe-env (car payload) (cadr payload) 7)
                       (p4-bvr--measure-inner femacs fe-env payload 5)))
               (m-el (if (eq kind 'delta)
                         (p4-bvr--measure-eval-delta elisp elisp el-env (car payload) (cadr payload) 7)
                       (p4-bvr--measure-inner elisp el-env payload 5)))
               (ms-ref (plist-get m-ref :ms))
               (ms-fe (plist-get m-fe :ms))
               (ms-el (plist-get m-el :ms))
               (r-fe (/ ms-fe (max ms-ref 0.01)))
               (r-el (/ ms-el (max ms-ref 0.01))))
          (unless (and (equal (plist-get m-fe :result) (plist-get m-ref :result))
                       (equal (plist-get m-el :result) (plist-get m-ref :result)))
            (p4-bvr--die "%s result mismatch: ref=%S femacs=%S elisp=%S"
                         label (plist-get m-ref :result) (plist-get m-fe :result) (plist-get m-el :result)))
          (when (and enforce-abs max-abs)
            (when (> ms-fe max-abs)
              (p4-bvr--die "%s femacs %.2fms exceeded abs limit %.2fms" label ms-fe max-abs))
            (when (> ms-el max-abs)
              (p4-bvr--die "%s elisp %.2fms exceeded abs limit %.2fms" label ms-el max-abs)))
          (when (> r-fe max-ratio)
            (p4-bvr--die "%s femacs ratio %.3fx exceeded %.3fx (fe=%.2f ref=%.2f)"
                         label r-fe max-ratio ms-fe ms-ref))
          (when (> r-el max-ratio)
            (p4-bvr--die "%s elisp ratio %.3fx exceeded %.3fx (el=%.2f ref=%.2f)"
                         label r-el max-ratio ms-el ms-ref))
          (push (format "%-34s | %9.2f | %9.2f (%4.2fx) | %9.2f (%4.2fx) | PASS"
                        label ms-ref ms-fe r-fe ms-el r-el)
                lines)
          (when (eq kind 'delta)
            (push (format "  Delta timing %s: ref cpu=%.2fms wall=%.2fms | femacs cpu=%.2fms wall=%.2fms | elisp cpu=%.2fms wall=%.2fms"
                          label ms-ref (plist-get m-ref :wall-ms)
                          ms-fe (plist-get m-fe :wall-ms)
                          ms-el (plist-get m-el :wall-ms))
                  delta-lines))
          (when (plist-get m-fe :jit)
            (push (format "  JIT (femacs | %s): %S" label (plist-get m-fe :jit)) jit-lines))
          (when (plist-get m-el :jit)
            (push (format "  JIT (elisp  | %s): %S" label (plist-get m-el :jit)) jit-lines))))
      (push "-----------------------------------+-----------+-----------------+-----------------+-------" lines)
      (dolist (dl (nreverse delta-lines))
        (push dl lines))
      (setq lines (p4-bvr--check-gc femacs fe-jit1 lines))
      (setq lines (p4-bvr--check-gc elisp el-jit1 lines))
      (dolist (jl (nreverse jit-lines))
        (push jl lines))
      (setq lines (p4-bvr--check-elisp-4core elisp el-jit1 lines))
      (push (format "  Host profile: %s (abs-cap=%s; ratio/GC/No-GIL gates enforced strictly)"
                    system-configuration (if enforce-abs "enforced" "arm64-only"))
            lines)
      (p4-bvr--emit-report
       (append (nreverse lines) workload-lines '("BENCH_VS_REFERENCE_VM_ALL_PASS"))
       out-path))))

(when (and noninteractive
           load-file-name
           (let ((sc (cadr (or (member "--script" command-line-args)
                               (member "-scriptload" command-line-args)))))
             (and sc (equal (file-truename sc) (file-truename load-file-name)))))
  (let* ((raw command-line-args-left)
         (args (if (equal (car raw) "--") (cdr raw) raw)))
    (setq command-line-args-left nil)
    (p4-bvr--main args)))

(provide 'bench-vs-reference-vm)
;;; bench-vs-reference-vm.el ends here
