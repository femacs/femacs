;;; suite-ert-core.el --- Parallel LPT-scheduled core ERT suites -*- lexical-binding: t; -*-

;;; Commentary:
;; Dispatches 20 high-frequency core ERT files (`test/src/*-tests.el` +
;; `test/lisp/sort-tests.el`) as independent parallel workers under `fe-test'.

;;; Code:

(require 'fe-test-dsl)

(let* ((targets (fe-test-targets))
       (editor (plist-get targets :editor))
       (ert-files '("editor/test/src/buffer-tests.el"
                    "editor/test/src/callint-tests.el"
                    "editor/test/src/casefiddle-tests.el"
                    "editor/test/src/character-tests.el"
                    "editor/test/src/chartab-tests.el"
                    "editor/test/src/cmds-tests.el"
                    "editor/test/src/data-tests.el"
                    "editor/test/src/doc-tests.el"
                    "editor/test/src/editfns-tests.el"
                    "editor/test/src/eval-tests.el"
                    "editor/test/src/floatfns-tests.el"
                    "editor/test/src/fns-tests.el"
                    "editor/test/src/json-tests.el"
                    "editor/test/src/keymap-tests.el"
                    "editor/test/src/marker-tests.el"
                    "editor/test/src/search-tests.el"
                    "editor/test/src/syntax-tests.el"
                    "editor/test/src/textprop-tests.el"
                    "editor/test/src/undo-tests.el"
                    "editor/test/lisp/sort-tests.el")))
  (when editor
    (let ((runtime-inputs (fe-test-product-runtime-inputs editor)))
      (dolist (rel ert-files)
        (when (file-regular-p (fe-test-path rel))
          (let* ((base (file-name-sans-extension (file-name-nondirectory rel)))
                 (id (concat "ert/" base)))
            (fe-test-register-case
             :id id
             :suite "ert"
             :title (format "Core ERT %s" rel)
             :command (list editor "--batch" "-Q"
                            "-l" "ert"
                            "-l" rel
                            "--eval" "(ert-run-tests-batch-and-exit '(not (tag :expensive-test)))")
             :env (cons '("LC_ALL" . "C") fe-test-hermetic-editor-env)
             :timeout-ms 120000
             :heavy (member base '("buffer-tests" "editfns-tests" "fns-tests" "eval-tests" "sort-tests"))
             :cacheable (not (null runtime-inputs))
             :cache-inputs (and runtime-inputs (append runtime-inputs (list rel)))
             :tags '("ert" "core"))))))))

;;; suite-ert-core.el ends here
