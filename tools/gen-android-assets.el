;;; gen-android-assets.el --- Stage Android APK assets/ tree -*- lexical-binding: t; -*-

;;; Commentary:
;; Pure Elisp replacement for tools/gen-android-assets.py.

;;; Code:

(require 'cl-lib)
(require 'std/archive)
(require 'std/fs)
(require 'std/path)
(require 'std/proc)

(defconst gen-android-assets--junk-exact '(".gitignore" ".DS_Store" "Makefile" "makefile.in" "Makefile.in"))
(defconst gen-android-assets--optional '("info"))

(defun gen-android-assets--die (msg &rest args)
  "Print MSG formatted with ARGS to stderr and exit non-zero."
  (princ (concat (apply #'format msg args) "\n") #'external-debugging-output)
  (kill-emacs 1))

(defun gen-android-assets--junk-p (path)
  "Return non-nil if PATH matches C's Android asset junk filter."
  (let ((name (file-name-nondirectory path)))
    (or (member name gen-android-assets--junk-exact)
        (string-prefix-p "#" name)
        (string-prefix-p ".#" name)
        (string-prefix-p "ChangeLog" name)
        (string-suffix-p "~" name)
        (string-suffix-p ".orig" name))))

(defun gen-android-assets--stage (trees out report-only)
  "Stage TREES into OUT/assets unless REPORT-ONLY, returning (FILES . BYTES)."
  (let ((files 0)
        (total 0)
        (err nil))
    (dolist (pair trees)
      (unless err
        (let ((name (car pair))
              (src (cdr pair)))
          (cond
           ((not (file-directory-p src))
            (if (member name gen-android-assets--optional)
                (princ (format "note: %s is not built yet (generated); staging the rest\n" src))
              (princ (format "missing source tree: %s\n" src) #'external-debugging-output)
              (setq err t)))
           (t
            (let ((dst-root (when out (std-path-join (list out "assets" name)))))
              (dolist (p (sort (std-fs-glob src "**/*") #'string<))
                (when (and (file-regular-p p) (not (gen-android-assets--junk-p p)))
                  (let ((sz (or (nth 7 (file-attributes p)) 0)))
                    (setq files (1+ files) total (+ total sz))
                    (unless report-only
                      (let ((dst (std-path-join (list dst-root (file-relative-name p src)))))
                        (std-fs-mkdir-p (directory-file-name (file-name-directory dst)))
                        (copy-file p dst t))))))))))))
    (if err (cons 0 0) (cons files total))))

(defun gen-android-assets--gzip-large-el (out)
  "Gzip .el files whose .elc >= 1536 bytes plus etc/publicsuffix.txt."
  (let ((count 0)
        (lisp-dir (std-path-join (list out "assets" "lisp"))))
    (when (file-directory-p lisp-dir)
      (dolist (elc (sort (std-fs-glob lisp-dir "**/*.elc") #'string<))
        (let ((sz (or (nth 7 (file-attributes elc)) 0)))
          (when (>= sz 1536)
            (let ((el (concat (file-name-sans-extension elc) ".el"))
                  (elgz (concat (file-name-sans-extension elc) ".el.gz")))
              (when (and (file-regular-p el) (not (file-exists-p elgz)))
                (std-fs-write-bytes elgz (std-gzip-compress (std-fs-read-bytes el)) t)
                (delete-file el)
                (setq count (1+ count))))))))
    (let ((suffix (std-path-join (list out "assets" "etc" "publicsuffix.txt")))
          (suffix-gz (std-path-join (list out "assets" "etc" "publicsuffix.txt.gz"))))
      (when (and (file-regular-p suffix) (not (file-exists-p suffix-gz)))
        (std-fs-write-bytes suffix-gz (std-gzip-compress (std-fs-read-bytes suffix)) t)
        (delete-file suffix)
        (setq count (1+ count))))
    count))

(defun gen-android-assets--build-metadata (repo out)
  "Write assets/version and assets/build_info under OUT for REPO."
  (let* ((assets (std-path-join (list out "assets")))
         (r-head (std-proc-run "git" (list "-C" repo "rev-parse" "HEAD")))
         (r-branch (std-proc-run "git" (list "-C" repo "rev-parse" "--abbrev-ref" "HEAD")))
         (head (let ((s (string-trim (or (gethash "stdout" r-head) ""))))
                 (if (or (not (gethash "ok" r-head)) (string-empty-p s)) "Unknown" s)))
         (branch (let ((s (string-trim (or (gethash "stdout" r-branch) ""))))
                   (if (or (not (gethash "ok" r-branch)) (string-empty-p s)) "Unknown" s)))
         (r-host (std-proc-run "hostname" nil))
         (host (string-trim (or (gethash "stdout" r-host) ""))))
    (std-fs-write-string (std-path-join (list assets "version")) (format "%s\n%s\n" head branch) t)
    (std-fs-write-string (std-path-join (list assets "build_info"))
                         (format "%s\n%d\n" host (floor (float-time))) t)))

(defun gen-android-assets--directory-tree (out tool)
  "Run asset-directory-tool TOOL to emit assets/directory-tree under OUT."
  (unless (and tool (file-regular-p tool))
    (error "Pass the independently built --asset-directory-tool executable"))
  (let* ((assets (std-path-join (list out "assets")))
         (tree (std-path-join (list assets "directory-tree")))
         (res (std-proc-run tool (list assets tree))))
    (when (/= (or (gethash "code" res) 1) 0)
      (let ((msg (string-trim (concat (or (gethash "stderr" res) "") (or (gethash "stdout" res) "")))))
        (error "asset-directory-tool failed: %s" (substring msg 0 (min 200 (length msg))))))
    (unless (file-regular-p tree)
      (error "Asset tool returned success without directory-tree"))
    "directory-tree written"))

(when (and noninteractive
           load-file-name
           (let ((sc (cadr (or (member "--script" command-line-args)
                               (member "-scriptload" command-line-args)))))
             (and sc (equal (file-truename sc) (file-truename load-file-name)))))
  (let* ((raw command-line-args-left)
         (args (if (equal (car raw) "--") (cdr raw) raw))
         (script-file (expand-file-name load-file-name))
         (repo (file-truename (directory-file-name (file-name-directory (directory-file-name (file-name-directory script-file))))))
         (asset-tool nil)
         (info-dir nil)
         (out-dir nil)
         (report nil))
    (setq command-line-args-left nil)
    (while args
      (let ((tok (pop args)))
        (cond
         ((equal tok "--asset-directory-tool") (setq asset-tool (pop args)))
         ((equal tok "--info") (setq info-dir (pop args)))
         ((equal tok "--out") (setq out-dir (pop args)))
         ((equal tok "--report") (setq report t))
         (t (gen-android-assets--die "unknown option: %s" tok)))))
    (let ((trees (list (cons "lisp" (std-path-join (list repo "editor" "lisp")))
                       (cons "etc" (std-path-join (list repo "editor" "etc")))
                       (cons "info" (if info-dir (expand-file-name info-dir repo)
                                      (std-path-join (list repo "build" "info"))))
                       (cons "bitmaps" (std-path-join (list repo "crates" "lisp-vm" "src" "ported" "src" "bitmaps"))))))
      (when out-dir
        (let ((resolved (expand-file-name out-dir repo))
              (build-d (file-truename (std-path-join (list repo "build"))))
              (cache-d (file-truename (std-path-join (list repo ".femacs-cache")))))
          (unless (or (file-in-directory-p resolved build-d)
                      (file-in-directory-p resolved cache-d))
            (gen-android-assets--die "asset output must be under owned build/ or .femacs-cache/"))
          (when (file-exists-p resolved)
            (gen-android-assets--die "asset output must be a fresh owned build/cache directory"))
          (unless (and asset-tool (file-regular-p (expand-file-name asset-tool repo)))
            (gen-android-assets--die "explicit --asset-directory-tool is required"))
          (setq out-dir resolved)))
      (when (and (null out-dir) (not report))
        (gen-android-assets--die "give --out DIR (to stage) or --report (to count)"))
      (let* ((res (gen-android-assets--stage trees out-dir (or report (null out-dir))))
             (files (car res))
             (total (cdr res)))
        (if (or report (null out-dir))
            (progn
              (princ (format "assets: %d file(s), %.1f MiB (report only)\n"
                             files (/ (float total) (* 1024 1024))))
              (when (= files 0) (kill-emacs 1)))
          (let* ((gz (gen-android-assets--gzip-large-el out-dir))
                 (_ (gen-android-assets--build-metadata repo out-dir))
                 (note (gen-android-assets--directory-tree out-dir (expand-file-name asset-tool repo))))
            (princ (format "assets: %d file(s), %.1f MiB staged in %s; %d file(s) gzipped (C 236-250); %s\n"
                           files (/ (float total) (* 1024 1024)) out-dir gz note))
            (when (= files 0) (kill-emacs 1))))))))

(provide 'gen-android-assets)
;;; gen-android-assets.el ends here
