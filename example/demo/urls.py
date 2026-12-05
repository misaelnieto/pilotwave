from django.urls import path

from . import views

urlpatterns = [
    path('', views.index, name='index'),
    path('email/', views.email_view, name='email'),
    path('image/<str:op>/', views.image_view, name='image'),
    path('html/', views.html_view, name='html'),
    path('tasks/', views.tasks_view, name='tasks'),
]
