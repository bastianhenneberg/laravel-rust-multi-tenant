// The application's user model the documentation's examples share.
#[laravel::model::model]
#[derive(laravel::auth::Authenticatable)]
pub struct User {
    pub id: i64,
    #[auth(username)]
    pub name: String,
    #[serde(skip)]
    pub password: laravel::hash::PasswordHash,
    #[serde(skip)]
    pub remember_token: Option<laravel::auth::RememberToken>,
    #[default]
    pub is_super_admin: bool,
}
