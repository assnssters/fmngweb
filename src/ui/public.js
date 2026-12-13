(function () {
    'use strict';
    const settings = window.WinMNGSettings;
    settings?.registerTranslations({
        en: {
            'public.showPassword': 'Show password', 'public.hidePassword': 'Hide password',
            'public.theme': 'Switch light or dark theme', 'public.signingIn': 'Please wait…'
        },
        vi: {
            'public.skip': 'Bỏ qua đến nội dung', 'public.product': 'Quản lý máy chủ',
            'public.theme': 'Chuyển chủ đề sáng hoặc tối', 'public.language': 'Ngôn ngữ',
            'public.eyebrow': 'KHÔNG GIAN LÀM VIỆC LUÔN KẾT NỐI',
            'public.welcomeLineOne': 'Mọi thứ bạn cần.', 'public.welcomeLineTwo': 'Một nơi quản lý.',
            'public.intro': 'Theo dõi và quản lý máy chủ, dù bạn đang ở bất cứ đâu.',
            'public.footer': 'Công cụ của bạn. Không gian của bạn.',
            'public.firstRun': 'CÙNG BẮT ĐẦU', 'public.setupTitle': 'Thiết lập không gian của bạn',
            'public.setupDescription': 'Tạo mật khẩu quản trị để bắt đầu quản lý máy chủ này.',
            'public.welcomeBack': 'CHÀO MỪNG TRỞ LẠI', 'public.signIn': 'Đăng nhập',
            'public.signInDescription': 'Nhập mật khẩu máy chủ để tiếp tục vào không gian làm việc.',
            'public.password': 'Mật khẩu', 'public.passwordPlaceholder': 'Nhập mật khẩu của bạn',
            'public.passwordHint': 'Dùng ít nhất 8 ký tự.', 'public.confirmPassword': 'Xác nhận mật khẩu',
            'public.confirmPlaceholder': 'Nhập lại mật khẩu của bạn', 'public.createPassword': 'Tạo mật khẩu',
            'public.showPassword': 'Hiện mật khẩu', 'public.hidePassword': 'Ẩn mật khẩu',
            'public.signingIn': 'Vui lòng chờ…', 'public.serverAccount': 'Dùng mật khẩu đã cấu hình cho máy chủ này.',
            'public.errorLineOne': 'Đưa bạn trở lại', 'public.errorLineTwo': 'đúng nơi cần đến.',
            'public.errorIntro': 'Một chút gián đoạn. Không gian làm việc vẫn ở ngay đây.',
            'public.goBack': 'Quay lại',
            'Go home': 'Về trang chính', 'Sign in': 'Đăng nhập',
            'Set up administrator password': 'Thiết lập mật khẩu quản trị',
            'Set password': 'Đặt mật khẩu', 'Password...': 'Nhập mật khẩu...',
            'Confirm password': 'Xác nhận mật khẩu',
            'This is the first run. Choose a password of at least 8 characters and confirm it to continue.': 'Đây là lần chạy đầu tiên. Chọn mật khẩu có ít nhất 8 ký tự và xác nhận để tiếp tục.',
            'Incorrect password.': 'Mật khẩu không đúng. Hãy thử lại.',
            'Use a password with at least 8 characters.': 'Dùng mật khẩu có ít nhất 8 ký tự.',
            'Passwords do not match.': 'Mật khẩu xác nhận không khớp.',
            'Password setup already completed. Sign in.': 'Mật khẩu đã được thiết lập. Vui lòng đăng nhập.',
            'Password too long': 'Mật khẩu quá dài.',
            'Too many login attempts; retry after one minute': 'Đăng nhập quá nhiều lần. Hãy thử lại sau một phút.',
            'Password setup busy; retry shortly': 'Đang thiết lập mật khẩu. Hãy thử lại sau ít phút.',
            'Login busy; retry shortly': 'Đang xử lý đăng nhập. Hãy thử lại sau ít phút.',
            'Password setup failed': 'Không thể thiết lập mật khẩu.',
            'Unable to save password. Check the data directory permissions.': 'Không lưu được mật khẩu. Hãy kiểm tra quyền thư mục dữ liệu.',
            'Page not found': 'Không tìm thấy trang',
            'The page you requested could not be found.': 'Không tìm thấy trang bạn yêu cầu.',
            'Access denied': 'Không có quyền truy cập',
            'You do not have permission to open this page.': 'Bạn không có quyền mở trang này.',
            'Something went wrong': 'Đã xảy ra lỗi',
            'Please try again in a moment.': 'Vui lòng thử lại sau ít phút.',
            'Too many requests': 'Có quá nhiều yêu cầu',
            'Bad request': 'Yêu cầu không hợp lệ',
            'Service unavailable': 'Dịch vụ chưa sẵn sàng',
            'Not authenticated': 'Bạn chưa đăng nhập',
            'Cross-origin request denied': 'Yêu cầu từ nguồn khác đã bị từ chối',
            "We couldn't find that page": 'Không tìm thấy trang này',
            "Access isn't available": 'Không có quyền truy cập',
            'Sign in to continue': 'Đăng nhập để tiếp tục',
            "Let's pause for a moment": 'Vui lòng chờ một chút',
            "Something doesn't look right": 'Yêu cầu có thông tin không hợp lệ',
            "That action isn't available": 'Thao tác này không khả dụng',
            'That request is too large': 'Yêu cầu này quá lớn',
            "We couldn't complete that request": 'Không thể hoàn tất yêu cầu này',
            'This page could not be found. Choose a section from your workspace to continue.': 'Không tìm thấy trang này. Hãy chọn một mục trong không gian làm việc để tiếp tục.',
            'This service is temporarily unavailable. Please try again shortly.': 'Dịch vụ tạm thời chưa sẵn sàng. Vui lòng thử lại sau ít phút.',
            "The server couldn't finish this request. Try again in a moment.": 'Máy chủ chưa thể hoàn tất yêu cầu này. Vui lòng thử lại sau ít phút.',
            'There have been too many attempts. Wait a minute before trying again.': 'Có quá nhiều lần thử. Vui lòng chờ một phút trước khi thử lại.',
            'Check your request and try again, or return to the home page.': 'Hãy kiểm tra yêu cầu và thử lại, hoặc quay về trang chính.',
            "The page may have moved, or this section isn't included. Use the menu to find an available page.": 'Trang có thể đã được chuyển hoặc mục này chưa được tích hợp. Hãy dùng menu để tìm trang hiện có.',
            'No sections are included in this build.': 'Bản dựng này chưa có mục nào.'
        }
    });
    const language = document.getElementById('public-language');
    if (language && settings) {
        language.value = settings.get().language;
        language.addEventListener('change', () => settings.set({ language: language.value }));
        settings.subscribe(value => { language.value = value.language; });
    }
    const theme = document.getElementById('public-theme');
    if (theme && settings) {
        const syncTheme = () => theme.setAttribute('aria-pressed', String(settings.getTheme() === 'dark'));
        theme.addEventListener('click', () => {
            settings.setTheme(settings.getTheme() === 'dark' ? 'light' : 'dark');
        });
        window.addEventListener('winmng:theme', syncTheme);
        syncTheme();
    }
    document.querySelectorAll('[data-password-toggle]').forEach(button => {
        const input = document.getElementById(button.getAttribute('aria-controls'));
        if (!input) return;
        button.addEventListener('click', () => {
            const showing = input.type === 'password';
            input.type = showing ? 'text' : 'password';
            button.setAttribute('aria-pressed', String(showing));
            const key = showing ? 'public.hidePassword' : 'public.showPassword';
            button.setAttribute('data-i18n-aria-label', key);
            button.setAttribute('aria-label', settings?.t(key) || (showing ? 'Hide password' : 'Show password'));
            const icon = button.querySelector('i');
            if (icon) icon.className = showing ? 'fas fa-eye-slash' : 'fas fa-eye';
        });
    });
    const form = document.getElementById('login-form');
    const submit = document.getElementById('login-submit');
    const progress = document.getElementById('login-progress');
    if (form && submit) {
        let submitting = false;
        form.addEventListener('submit', event => {
            if (submitting) { event.preventDefault(); return; }
            submitting = true;
            submit.disabled = true;
            form.setAttribute('aria-busy', 'true');
            if (progress) progress.hidden = false;
        });
        window.addEventListener('pageshow', () => {
            submitting = false;
            submit.disabled = false;
            form.removeAttribute('aria-busy');
            if (progress) progress.hidden = true;
        });
    }
    const back = document.getElementById('public-back');
    if (back && window.history.length > 1) {
        back.hidden = false;
        back.addEventListener('click', () => window.history.back());
    }
    settings?.translate();
})();
