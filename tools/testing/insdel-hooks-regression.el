;;; insdel-hooks-regression.el --- P-515 modification-hook regression -*- lexical-binding: t -*-

;; Regression coverage for the P-515 modification-hook fast paths.
;; Run: elisp --batch -Q --script tools/testing/insdel-hooks-regression.el
;; Prints a deterministic transcript; the candidate and GNU must match.

(defvar p515-log nil)

(defun p515-reset ()
  (setq p515-log nil))

(defun p515-record (&rest args)
  (push args p515-log))

(defun p515-emit (label)
  (princ (format "P515 %s %S\n" label (nreverse p515-log)))
  (setq p515-log nil))

;; 1. before/after-change hooks still run with the original arguments.
(with-temp-buffer
  (p515-reset)
  (let ((before-change-functions (list #'p515-record))
        (after-change-functions (list #'p515-record)))
    (insert "abc"))
  (unless (= (length p515-log) 2)
    (error "P515 hooks count: %S" p515-log))
  (p515-emit "hooks"))

;; 2. first-change-hook runs once, on the first modification only.
(with-temp-buffer
  (p515-reset)
  (let ((first-change-hook (list #'p515-record)))
    (insert "a")
    (insert "b"))
  (unless (= (length p515-log) 1)
    (error "P515 first-change count: %S" p515-log))
  (p515-emit "first-change"))

;; 3. overlay modification hooks still run.
(with-temp-buffer
  (insert "abc")
  (p515-reset)
  (let ((ov (make-overlay 2 3)))
    (overlay-put ov 'insert-in-front-hooks (list #'p515-record))
    (overlay-put ov 'insert-behind-hooks (list #'p515-record))
    (overlay-put ov 'modification-hooks (list #'p515-record))
    (goto-char 2)
    (insert "X")
    (delete-overlay ov))
  (unless (>= (length p515-log) 1)
    (error "P515 overlay hook count: %S" p515-log))
  (p515-emit "overlay"))

;; 4. text-property insert-in-front/behind hooks still run.
(with-temp-buffer
  (insert "abc")
  (put-text-property 2 3 'insert-in-front-hooks (list #'p515-record))
  (p515-reset)
  (goto-char 2)
  (insert "X")
  (unless (>= (length p515-log) 1)
    (error "P515 interval hook count: %S" p515-log))
  (p515-emit "interval"))

;; 5. read-only still signals, and inhibit-read-only still permits.
(with-temp-buffer
  (setq buffer-read-only t)
  (let ((threw nil))
    (condition-case nil
        (insert "x")
      (buffer-read-only (setq threw t)))
    (unless threw (error "P515 read-only did not signal"))
    (let ((inhibit-read-only t))
      (insert "x"))
    (unless (equal (buffer-string) "x")
      (error "P515 inhibit-read-only content: %S" (buffer-string))))
  (princ "P515 read-only OK\n"))

;; 6. undo still records the insertion.
(with-temp-buffer
  (setq buffer-undo-list nil)
  (insert "abc")
  (unless buffer-undo-list (error "P515 undo list empty"))
  (unless (equal (buffer-string) "abc") (error "P515 undo content"))
  (princ (format "P515 undo list=%S\n" buffer-undo-list)))

;; 7. deactivate-mark is still set, including a buffer-local binding.
(with-temp-buffer
  (setq deactivate-mark nil)
  (insert "a")
  (unless (eq deactivate-mark t)
    (error "P515 deactivate-mark global: %S" deactivate-mark))
  (princ "P515 deactivate-global OK\n"))
(with-temp-buffer
  (setq deactivate-mark t)
  (set (make-local-variable 'deactivate-mark) nil)
  (insert "a")
  (unless (eq deactivate-mark t)
    (error "P515 deactivate-mark local: %S" deactivate-mark))
  (kill-local-variable 'deactivate-mark)
  (setq deactivate-mark nil)
  (princ "P515 deactivate-local OK\n"))

;; 8. a variable watcher still observes every write.
(with-temp-buffer
  (p515-reset)
  (let ((watch (lambda (&rest args) (push args p515-log))))
    (add-variable-watcher 'deactivate-mark watch)
    (unwind-protect
        (progn
          (setq deactivate-mark nil)
          (insert "a")
          (insert "b"))
      (remove-variable-watcher 'deactivate-mark watch)))
  (unless (>= (length p515-log) 3)
    (error "P515 deactivate watcher count: %S" p515-log))
  (p515-emit "deactivate-watch"))

;; 9. inhibit-modification-hooks still suppresses hooks.
(with-temp-buffer
  (p515-reset)
  (let ((before-change-functions (list #'p515-record))
        (after-change-functions (list #'p515-record))
        (inhibit-modification-hooks t))
    (insert "abc"))
  (unless (null p515-log)
    (error "P515 inhibit-hooks ran: %S" p515-log))
  (princ "P515 inhibit-hooks OK\n"))

;; 10. no-hook path still inserts the right bytes.
(with-temp-buffer
  (insert "abc")
  (unless (equal (buffer-string) "abc") (error "P515 plain content"))
  (princ "P515 plain OK\n"))

(princ "P515_INSDEL_HOOKS_OK\n")

(provide 'insdel-hooks-regression)
;;; insdel-hooks-regression.el ends here
